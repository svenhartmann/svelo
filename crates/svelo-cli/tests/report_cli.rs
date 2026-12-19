//! `svelo report`: the shareable single-file report the desktop
//! writes with File → Export → Report….

use std::fs;
use std::path::Path;

use assert_cmd::Command;

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn fixture(dir: &Path) -> std::path::PathBuf {
    let root = dir.join("py-layers");
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/py-layers"),
        &root,
    );
    root
}

fn svelo(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::cargo_bin("svelo")
        .expect("binary")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("runs")
}

#[test]
fn report_prints_the_markdown_report() {
    let dir = tempfile::tempdir().unwrap();
    let root = fixture(dir.path());
    let output = svelo(&root, &["report", "."]);
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.starts_with("# Svelo report: py-layers\n"), "{text}");
    for section in ["## Gate findings", "## Review priorities", "```mermaid"] {
        assert!(text.contains(section), "{section}: {text}");
    }
}

#[test]
fn report_out_writes_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = fixture(dir.path());
    let target = dir.path().join("share.md");
    let output = svelo(
        dir.path(),
        &[
            "report",
            root.to_str().unwrap(),
            "--out",
            target.to_str().unwrap(),
        ],
    );
    assert!(output.status.success(), "{output:?}");
    let text = fs::read_to_string(&target).expect("written");
    assert!(text.contains("## Diagrams"), "{text}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("share.md"), "{stdout}");
}

#[test]
fn report_html_writes_deterministic_self_contained_bundle_without_local_paths() {
    let dir = tempfile::tempdir().unwrap();
    let root = fixture(dir.path());
    let out1 = dir.path().join("report1.html");
    let out2 = dir.path().join("report2.html");
    for target in [&out1, &out2] {
        let output = svelo(
            dir.path(),
            &[
                "report",
                root.to_str().unwrap(),
                "--format",
                "html",
                "--out",
                target.to_str().unwrap(),
            ],
        );
        assert!(output.status.success(), "{output:?}");
    }
    let html1 = fs::read_to_string(&out1).expect("read html1");
    let html2 = fs::read_to_string(&out2).expect("read html2");
    assert_eq!(html1, html2, "two runs must be byte-identical");
    assert!(html1.starts_with("<!DOCTYPE html>"), "{html1}");
    assert!(html1.contains("Content-Security-Policy"));
    assert!(html1.contains("sha256-"));
    assert!(html1.contains("<script type=\"application/json\" id=\"svelo-data\">"));
    assert!(!html1.contains(&*root.to_string_lossy()));
}

#[test]
fn html_format_is_rejected_on_check_and_scan_with_exit_2() {
    let dir = tempfile::tempdir().unwrap();
    let root = fixture(dir.path());
    for cmd in ["check", "scan"] {
        let output = svelo(
            dir.path(),
            &[cmd, root.to_str().unwrap(), "--format", "html"],
        );
        assert_eq!(output.status.code(), Some(2), "{cmd}: {output:?}");
    }
}
