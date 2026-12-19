//! Windows starter for confined project compiler tooling (ADR 0007).
//!
//! `svelo-confine [--run DIR | --read DIR | --write DIR | --env VAR]... -- PROGRAM [ARGS]...`
//! starts PROGRAM in an ephemeral per-run AppContainer: no network capability,
//! and of the user's files only the listed directories (`--run`: read and
//! execute, `--read`: read, `--write`: everything but execute). Temporary ACEs
//! and the ephemeral AppContainer profile are revoked and deleted on exit. A
//! job object ends PROGRAM with the starter; the exit code is passed on.

#[cfg(not(windows))]
pub fn run_main() -> ! {
    eprintln!("svelo-confine runs on Windows only");
    std::process::exit(2);
}

#[cfg(windows)]
pub fn run_main() -> ! {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    match windows::run(&args) {
        Ok(code) => std::process::exit(code),
        Err(message) => {
            eprintln!("svelo-confine: {message}");
            std::process::exit(125);
        }
    }
}

#[cfg(windows)]
mod windows {
    use std::ffi::{OsStr, OsString, c_void};
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::ptr::{null, null_mut};
    use std::time::{SystemTime, UNIX_EPOCH};
    use svelo_core::CanonicalPath;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW, NO_MULTIPLE_TRUSTEE, REVOKE_ACCESS,
        SE_FILE_OBJECT, SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID,
        TRUSTEE_IS_WELL_KNOWN_GROUP, TRUSTEE_W,
    };
    use windows_sys::Win32::Security::Isolation::{
        CreateAppContainerProfile, DeleteAppContainerProfile,
    };
    use windows_sys::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, FreeSid, PSECURITY_DESCRIPTOR, PSID, SECURITY_CAPABILITIES,
        SUB_CONTAINERS_AND_OBJECTS_INHERIT,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ALL_ACCESS, FILE_EXECUTE, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ,
    };
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
        DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE,
        InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
        PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
        PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess,
        UpdateProcThreadAttribute, WaitForSingleObject,
    };

    fn wide(text: &OsStr) -> Vec<u16> {
        text.encode_wide().chain([0]).collect()
    }

    struct HandleGuard(HANDLE);

    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                // SAFETY: owned Win32 kernel handle.
                unsafe { CloseHandle(self.0) };
            }
        }
    }

    struct ProfileGuard {
        name: Vec<u16>,
        sid: PSID,
        granted: Vec<OsString>,
    }

    impl Drop for ProfileGuard {
        fn drop(&mut self) {
            for dir in self.granted.iter().rev() {
                let _ = apply_ace(dir, self.sid, 0, REVOKE_ACCESS);
            }
            if !self.sid.is_null() {
                // SAFETY: `sid` was allocated by CreateAppContainerProfile.
                unsafe { FreeSid(self.sid) };
            }
            // SAFETY: `name` is a valid NUL-terminated UTF-16 profile name.
            unsafe { DeleteAppContainerProfile(self.name.as_ptr()) };
        }
    }

    struct Plan {
        grants: Vec<(OsString, u32)>,
        /// The environment variables the program keeps; all others go.
        keep: Vec<OsString>,
        program: Vec<OsString>,
    }

    fn parse(args: &[OsString]) -> Result<Plan, String> {
        let mut grants = Vec::new();
        let mut keep = Vec::new();
        let mut rest = args.iter();
        while let Some(flag) = rest.next() {
            let rights = match flag.to_str() {
                Some("--run") => FILE_GENERIC_READ | FILE_GENERIC_EXECUTE,
                Some("--read") => FILE_GENERIC_READ,
                Some("--write") => FILE_ALL_ACCESS & !FILE_EXECUTE,
                Some("--env") => {
                    keep.push(rest.next().ok_or("a variable name must follow")?.clone());
                    continue;
                }
                Some("--") => break,
                _ => return Err(format!("unknown argument {}", flag.to_string_lossy())),
            };
            let dir = rest.next().ok_or("a directory must follow")?;
            grants.push((dir.clone(), rights));
        }
        let program: Vec<OsString> = rest.cloned().collect();
        if program.is_empty() {
            return Err("no program after --".into());
        }
        Ok(Plan {
            grants,
            keep,
            program,
        })
    }

    pub fn run(args: &[OsString]) -> Result<i32, String> {
        let plan = parse(args)?;
        let exe = startable(&plan)?;
        let mut profile = create_ephemeral_profile()?;
        for (dir, rights) in &plan.grants {
            apply_ace(dir, profile.sid, *rights, GRANT_ACCESS)?;
            profile.granted.push(dir.clone());
        }
        let env_block = build_env_block(&plan.keep);
        launch(profile.sid, &exe, &plan.program, &env_block)
    }

    /// Build a sorted UTF-16 `NAME=VALUE\0...\0\0` environment block for
    /// `CreateProcessW` without mutating the launcher's own environment.
    fn build_env_block(keep: &[OsString]) -> Vec<u16> {
        let mut entries: Vec<(OsString, OsString)> = std::env::vars_os()
            .filter(|(name, _)| {
                let hidden = name.to_string_lossy().contains('=');
                hidden || keep.iter().any(|k| k.eq_ignore_ascii_case(name))
            })
            .collect();
        entries.sort_by(|a, b| {
            a.0.to_string_lossy()
                .to_ascii_uppercase()
                .cmp(&b.0.to_string_lossy().to_ascii_uppercase())
        });
        let mut block = Vec::new();
        for (k, v) in entries {
            block.extend(k.encode_wide());
            block.push(b'=' as u16);
            block.extend(v.encode_wide());
            block.push(0);
        }
        if block.is_empty() {
            block.push(0);
        }
        block.push(0);
        block
    }

    /// CreateProcessW opens the program with this launcher's rights, not the
    /// container's: only programs from a `--run` directory or Windows' own
    /// directories start, so none from the project does.
    fn startable(plan: &Plan) -> Result<PathBuf, String> {
        let program = Path::new(&plan.program[0])
            .canonical()
            .map_err(|e| format!("{}: {e}", plan.program[0].to_string_lossy()))?;
        let run = plan
            .grants
            .iter()
            .filter(|(_, rights)| rights & FILE_EXECUTE != 0)
            .map(|(dir, _)| dir.clone());
        let allowed = run
            .chain(std::env::var_os("SystemRoot"))
            .filter_map(|dir| Path::new(&dir).canonical().ok())
            .any(|dir| program.starts_with(dir));
        if allowed {
            Ok(program)
        } else {
            Err(format!(
                "{} is outside the directories programs may start from",
                program.display()
            ))
        }
    }

    fn create_ephemeral_profile() -> Result<ProfileGuard, String> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let label = format!("Svelo.Run.{}.{:x}", std::process::id(), nanos);
        let name = wide(OsStr::new(&label));
        let mut sid: PSID = null_mut();
        // SAFETY: valid NUL-terminated UTF-16 strings; `sid` receives an owned SID.
        let created = unsafe {
            CreateAppContainerProfile(
                name.as_ptr(),
                name.as_ptr(),
                name.as_ptr(),
                null(),
                0,
                &mut sid,
            )
        };
        if created != 0 || sid.is_null() {
            return Err(format!("CreateAppContainerProfile failed: {created:#x}"));
        }
        Ok(ProfileGuard {
            name,
            sid,
            granted: Vec::new(),
        })
    }

    fn apply_ace(dir: &OsStr, sid: PSID, rights: u32, mode: i32) -> Result<(), String> {
        let mut path = wide(dir);
        let mut dacl: *mut ACL = null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: NUL-terminated path; out pointers are valid.
        let read = unsafe {
            GetNamedSecurityInfoW(
                path.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                &mut dacl,
                null_mut(),
                &mut descriptor,
            )
        };
        if read != 0 {
            return Err(format!(
                "reading the rights of {} failed: {read}",
                dir.to_string_lossy()
            ));
        }
        let result = update_dacl(&mut path, dacl, sid, rights, mode, dir);
        // SAFETY: allocated by GetNamedSecurityInfoW.
        unsafe { LocalFree(descriptor) };
        result
    }

    fn update_dacl(
        path: &mut [u16],
        dacl: *mut ACL,
        sid: PSID,
        rights: u32,
        mode: i32,
        dir: &OsStr,
    ) -> Result<(), String> {
        let entry = EXPLICIT_ACCESS_W {
            grfAccessPermissions: rights,
            grfAccessMode: mode,
            grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            Trustee: TRUSTEE_W {
                pMultipleTrustee: null_mut(),
                MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
                ptstrName: sid as *mut u16,
            },
        };
        let mut merged: *mut ACL = null_mut();
        // SAFETY: one valid entry; `dacl` may be null (empty DACL).
        let made = unsafe { SetEntriesInAclW(1, &entry, dacl, &mut merged) };
        if made != 0 {
            return Err(format!(
                "building the rights of {} failed: {made}",
                dir.to_string_lossy()
            ));
        }
        // SAFETY: NUL-terminated path; `merged` is a valid ACL.
        let set = unsafe {
            SetNamedSecurityInfoW(
                path.as_mut_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                merged,
                null_mut(),
            )
        };
        // SAFETY: allocated by SetEntriesInAclW.
        unsafe { LocalFree(merged.cast()) };
        if set != 0 {
            return Err(format!("updating {} failed: {set}", dir.to_string_lossy()));
        }
        Ok(())
    }

    /// A command line as the C runtime splits it (quotes and backslashes).
    fn command_line(program: &[OsString]) -> Vec<u16> {
        let mut line = String::new();
        for (i, arg) in program.iter().enumerate() {
            if i > 0 {
                line.push(' ');
            }
            let arg = arg.to_string_lossy();
            if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
                line.push_str(&arg);
                continue;
            }
            line.push('"');
            let mut slashes = 0;
            for c in arg.chars() {
                match c {
                    '\\' => slashes += 1,
                    '"' => {
                        line.push_str(&"\\".repeat(slashes * 2 + 1));
                        line.push('"');
                        slashes = 0;
                    }
                    _ => {
                        line.push_str(&"\\".repeat(slashes));
                        line.push(c);
                        slashes = 0;
                    }
                }
            }
            line.push_str(&"\\".repeat(slashes * 2));
            line.push('"');
        }
        OsStr::new(&line).encode_wide().chain([0]).collect()
    }

    fn valid_std_handles() -> ([HANDLE; 3], Vec<HANDLE>) {
        // SAFETY: querying this process's own standard handles.
        let stds = unsafe {
            [
                GetStdHandle(STD_INPUT_HANDLE),
                GetStdHandle(STD_OUTPUT_HANDLE),
                GetStdHandle(STD_ERROR_HANDLE),
            ]
        };
        let mut list = Vec::new();
        for h in stds {
            if !h.is_null() && h != INVALID_HANDLE_VALUE && !list.contains(&h) {
                list.push(h);
            }
        }
        (stds, list)
    }

    fn launch(
        sid: PSID,
        exe: &Path,
        program: &[OsString],
        env_block: &[u16],
    ) -> Result<i32, String> {
        let (stds, mut handle_list) = valid_std_handles();
        let attr_count = if handle_list.is_empty() { 1u32 } else { 2u32 };
        let mut size = 0usize;
        // SAFETY: the first call only reports the required byte size.
        unsafe { InitializeProcThreadAttributeList(null_mut(), attr_count, 0, &mut size) };
        if size == 0 {
            return Err("InitializeProcThreadAttributeList size query failed".into());
        }
        let mut buffer = vec![0usize; size.div_ceil(std::mem::size_of::<usize>())];
        let list = buffer.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
        let mut capabilities = SECURITY_CAPABILITIES {
            AppContainerSid: sid,
            Capabilities: null_mut(),
            CapabilityCount: 0,
            Reserved: 0,
        };
        // SAFETY: pointer-aligned buffer of `size` bytes; attributes outlive CreateProcessW.
        unsafe {
            if InitializeProcThreadAttributeList(list, attr_count, 0, &mut size) == 0 {
                return Err("InitializeProcThreadAttributeList failed".into());
            }
            let cap_ok = UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
                (&mut capabilities as *mut SECURITY_CAPABILITIES).cast(),
                std::mem::size_of::<SECURITY_CAPABILITIES>(),
                null_mut(),
                null(),
            ) != 0;
            let handles_ok = handle_list.is_empty()
                || UpdateProcThreadAttribute(
                    list,
                    0,
                    PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                    handle_list.as_mut_ptr().cast(),
                    handle_list.len() * std::mem::size_of::<HANDLE>(),
                    null_mut(),
                    null(),
                ) != 0;
            if !cap_ok || !handles_ok {
                DeleteProcThreadAttributeList(list);
                return Err("UpdateProcThreadAttribute failed".into());
            }
        }
        let started = start(list, exe, program, env_block, stds, !handle_list.is_empty());
        // SAFETY: initialized above.
        unsafe { DeleteProcThreadAttributeList(list) };
        let (process, thread) = started?;
        wait(process, thread)
    }

    fn start(
        list: LPPROC_THREAD_ATTRIBUTE_LIST,
        exe: &Path,
        program: &[OsString],
        env_block: &[u16],
        stds: [HANDLE; 3],
        inherit_handles: bool,
    ) -> Result<(HandleGuard, HandleGuard), String> {
        // SAFETY: plain C structs, zero is their documented empty state.
        let mut info: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        info.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        info.lpAttributeList = list;
        if inherit_handles {
            info.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            info.StartupInfo.hStdInput = stds[0];
            info.StartupInfo.hStdOutput = stds[1];
            info.StartupInfo.hStdError = stds[2];
        }
        let app = wide(exe.as_os_str());
        let mut line = command_line(program);
        let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: NUL-terminated app path, mutable command line, valid UTF-16 env block.
        let ok = unsafe {
            CreateProcessW(
                app.as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                i32::from(inherit_handles),
                EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
                env_block.as_ptr() as *const c_void,
                null(),
                &info.StartupInfo,
                &mut process,
            )
        };
        if ok == 0 {
            return Err(format!(
                "starting {} failed: {}",
                program[0].to_string_lossy(),
                std::io::Error::last_os_error()
            ));
        }
        Ok((HandleGuard(process.hProcess), HandleGuard(process.hThread)))
    }

    fn wait(process: HandleGuard, thread: HandleGuard) -> Result<i32, String> {
        // SAFETY: handles from CreateProcessW; the job ends the process with
        // the starter (kill on close), so a killed starter leaves nothing.
        unsafe {
            let job = HandleGuard(CreateJobObjectW(null(), null()));
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let limited = !job.0.is_null()
                && SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                ) != 0
                && AssignProcessToJobObject(job.0, process.0) != 0;
            if !limited {
                TerminateProcess(process.0, 125);
                return Err("the job object could not be set up".into());
            }
            if ResumeThread(thread.0) == u32::MAX {
                TerminateProcess(process.0, 125);
                return Err("ResumeThread failed".into());
            }
            WaitForSingleObject(process.0, INFINITE);
            let mut code = 0u32;
            GetExitCodeProcess(process.0, &mut code);
            Ok(code as i32)
        }
    }
}
