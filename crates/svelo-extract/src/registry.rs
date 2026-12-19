//! Language extractor registry: wires [`Lang`] to its [`Extractor`]
//! implementation without coupling [`crate::extract`] back to the concrete
//! scanner modules (which keeps `svelo-extract` free of file cycles).

use crate::extract::Extractor;
use crate::walk::Lang;

/// All extractors available in this build.
///
/// One entry per language scanner as it lands (T08–T12); a new language is
/// a new scanner appended here, not a rewrite.
pub fn registry() -> Vec<Box<dyn Extractor>> {
    vec![
        Box::new(crate::rust::RustExtractor),
        Box::new(crate::ts::TsExtractor::TS),
        Box::new(crate::ts::TsExtractor::JS),
        Box::new(crate::py::PyExtractor),
        Box::new(crate::java::JavaExtractor),
        Box::new(crate::cs::CsExtractor),
        Box::new(crate::php::PhpExtractor),
        Box::new(crate::go::GoExtractor),
        Box::new(crate::kotlin::KotlinExtractor),
        Box::new(crate::cpp::CppExtractor),
        Box::new(crate::swift::SwiftExtractor),
        Box::new(crate::ruby::RubyExtractor),
        Box::new(crate::scala::ScalaExtractor),
    ]
}

/// The extractor registered for `lang`, `None` while no scanner for that
/// language exists.
pub fn extractor_for(lang: Lang) -> Option<Box<dyn Extractor>> {
    Some(match lang {
        Lang::Rust => Box::new(crate::rust::RustExtractor),
        Lang::Ts => Box::new(crate::ts::TsExtractor::TS),
        Lang::Js => Box::new(crate::ts::TsExtractor::JS),
        Lang::Py => Box::new(crate::py::PyExtractor),
        Lang::Java => Box::new(crate::java::JavaExtractor),
        Lang::CSharp => Box::new(crate::cs::CsExtractor),
        Lang::Php => Box::new(crate::php::PhpExtractor),
        Lang::Go => Box::new(crate::go::GoExtractor),
        Lang::Kotlin => Box::new(crate::kotlin::KotlinExtractor),
        Lang::Cpp => Box::new(crate::cpp::CppExtractor),
        Lang::Swift => Box::new(crate::swift::SwiftExtractor),
        Lang::Ruby => Box::new(crate::ruby::RubyExtractor),
        Lang::Scala => Box::new(crate::scala::ScalaExtractor),
    })
}

/// The first of `extractors` whose [`Extractor::lang`] equals `lang`.
///
/// The seam that lets [`extractor_for`] be tested with dummy extractors
/// before the real scanners exist.
#[cfg(test)]
fn pick(extractors: Vec<Box<dyn Extractor>>, lang: Lang) -> Option<Box<dyn Extractor>> {
    extractors.into_iter().find(|e| e.lang() == lang)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::Extraction;

    struct DummyExtractor;

    impl Extractor for DummyExtractor {
        fn lang(&self) -> Lang {
            Lang::Py
        }
        fn extract(&self, _rel_path: &str, _content: &str) -> Extraction {
            Extraction::default()
        }
    }

    struct OtherDummyExtractor;

    impl Extractor for OtherDummyExtractor {
        fn lang(&self) -> Lang {
            Lang::Rust
        }
        fn extract(&self, _rel_path: &str, _content: &str) -> Extraction {
            Extraction::default()
        }
    }

    fn dummies() -> Vec<Box<dyn Extractor>> {
        vec![Box::new(DummyExtractor), Box::new(OtherDummyExtractor)]
    }

    #[test]
    fn pick_returns_the_extractor_matching_the_language() {
        let found = pick(dummies(), Lang::Py);
        assert!(matches!(&found, Some(e) if e.lang() == Lang::Py));
        let found = pick(dummies(), Lang::Rust);
        assert!(matches!(&found, Some(e) if e.lang() == Lang::Rust));
    }

    #[test]
    fn pick_returns_none_without_a_matching_extractor() {
        assert!(pick(dummies(), Lang::Php).is_none());
        assert!(pick(Vec::new(), Lang::Rust).is_none());
    }

    #[test]
    fn registry_holds_at_most_one_extractor_per_language() {
        let mut langs: Vec<Lang> = registry().iter().map(|e| e.lang()).collect();
        let total = langs.len();
        langs.sort();
        langs.dedup();
        assert_eq!(langs.len(), total, "duplicate language in registry");
    }

    #[test]
    fn extractor_for_agrees_with_the_registry() {
        let registered: Vec<Lang> = registry().iter().map(|e| e.lang()).collect();
        for lang in [
            Lang::Rust,
            Lang::Ts,
            Lang::Js,
            Lang::Py,
            Lang::Java,
            Lang::CSharp,
            Lang::Php,
            Lang::Go,
            Lang::Kotlin,
            Lang::Cpp,
            Lang::Swift,
            Lang::Ruby,
            Lang::Scala,
        ] {
            let found = extractor_for(lang);
            assert_eq!(found.is_some(), registered.contains(&lang), "lang {lang:?}");
            assert!(found.is_none_or(|e| e.lang() == lang));
        }
    }

    #[test]
    fn every_language_is_registered_with_expected_extensions() {
        for (ext, lang) in [
            ("c", Lang::Cpp),
            ("h", Lang::Cpp),
            ("cc", Lang::Cpp),
            ("cpp", Lang::Cpp),
            ("cxx", Lang::Cpp),
            ("hpp", Lang::Cpp),
            ("hh", Lang::Cpp),
            ("hxx", Lang::Cpp),
            ("cs", Lang::CSharp),
            ("go", Lang::Go),
            ("java", Lang::Java),
            ("js", Lang::Js),
            ("kt", Lang::Kotlin),
            ("php", Lang::Php),
            ("py", Lang::Py),
            ("rb", Lang::Ruby),
            ("rs", Lang::Rust),
            ("scala", Lang::Scala),
            ("swift", Lang::Swift),
            ("ts", Lang::Ts),
        ] {
            assert_eq!(Lang::from_extension(ext), Some(lang), "ext {ext}");
            assert!(registry().iter().any(|e| e.lang() == lang), "lang {lang:?}");
            assert!(matches!(&extractor_for(lang), Some(e) if e.lang() == lang));
        }
    }
}
