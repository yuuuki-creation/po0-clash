use rand::rngs::StdRng;
use rand::seq::IndexedRandom;
use rand::{RngExt, SeedableRng};
use regex_syntax::hir::{Class, Hir};

use super::*;

const SHAPES: &[&str] = &[
    r"(^|\.)ads[0-9]+\.example\.com$",
    r"(^|\.)cdn[a-c]?\.example\.com$",
    r"(^|\.)mirror\.(test|invalid)$",
    r".+\.zone-[0-9][0-9]\.example\.net$",
    r"(?i)(^|\.)Upper\.example\.org$",
    r"^alpha\.test$|^beta\.test$",
    r"^(gamma)\.test$",
    r"^[0-9]+$",
    r"delta(epsilon)?zeta",
    r"(^|\.)same\.test$",
    r"(^|\.)also-same\.test$",
    r"^ab{2,3}c\.test$",
    r"(?x) spaced \. test $",
    r"é\.test$",
];

fn compile(patterns: &[impl AsRef<str>]) -> Vec<Regex> {
    patterns
        .iter()
        .map(|pattern| Regex::new(pattern.as_ref()).unwrap())
        .collect()
}

fn list(patterns: &[impl AsRef<str>]) -> SiteRegexes {
    let mut list = SiteRegexes::default();
    for pattern in patterns {
        list.push(pattern.as_ref()).unwrap();
    }
    list
}

fn sample(hir: &Hir, rng: &mut StdRng, out: &mut String) {
    match hir.kind() {
        HirKind::Empty | HirKind::Look(_) => {}
        HirKind::Literal(literal) => out.push_str(std::str::from_utf8(&literal.0).unwrap()),
        HirKind::Class(Class::Unicode(class)) => {
            let usable: Vec<char> = "abcxyz0123456789-.ABUPR"
                .chars()
                .filter(|c| {
                    class
                        .ranges()
                        .iter()
                        .any(|range| range.start() <= *c && *c <= range.end())
                })
                .collect();
            out.push(
                usable
                    .choose(rng)
                    .copied()
                    .unwrap_or_else(|| class.ranges()[0].start()),
            );
        }
        HirKind::Class(Class::Bytes(class)) => out.push(char::from(class.ranges()[0].start())),
        HirKind::Repetition(repetition) => {
            let spare = repetition.max.map_or(2, |max| max - repetition.min);
            for _ in 0..repetition.min + rng.random_range(0..=spare.min(2)) {
                sample(&repetition.sub, rng, out);
            }
        }
        HirKind::Capture(capture) => sample(&capture.sub, rng, out),
        HirKind::Concat(parts) => parts.iter().for_each(|part| sample(part, rng, out)),
        HirKind::Alternation(branches) => sample(branches.choose(rng).unwrap(), rng, out),
    }
}

/// Names the pattern matches, and near misses of them.
fn names(pattern: &str, rng: &mut StdRng) -> Vec<String> {
    let hir = regex_syntax::parse(pattern).unwrap();
    let mut names = Vec::new();
    for _ in 0..40 {
        let mut name = String::new();
        sample(&hir, rng, &mut name);
        let chars: Vec<char> = name.chars().collect();
        names.push(format!("a.{name}"));
        names.push(format!("x{name}"));
        names.push(format!("{name}.x"));
        names.push(format!("{name}{name}"));
        names.push(name.to_uppercase());
        if !chars.is_empty() {
            let at = rng.random_range(0..chars.len());
            let mut changed = chars.clone();
            changed[at] = 'q';
            names.push(changed.iter().collect());
            changed.remove(at);
            names.push(changed.iter().collect());
        }
        names.push(name);
    }
    names
}

/// Holds the checked list, and each pattern checked on its own, to searching one after another.
fn assert_as_one_by_one(label: &str, patterns: &[impl AsRef<str>]) {
    let mut rng = StdRng::seed_from_u64(11);
    let plain = compile(patterns);
    let checked = list(patterns);
    for (pattern, regex) in patterns.iter().zip(&plain) {
        let pattern = pattern.as_ref();
        let alone = list(&[pattern]);
        let mut matched = 0;
        for name in names(pattern, &mut rng) {
            let expected = regex.is_match(&name);
            matched += usize::from(expected);
            assert_eq!(alone.is_match(&name), expected, "{label} {pattern} {name}");
            assert_eq!(
                checked.is_match(&name),
                plain.iter().any(|regex| regex.is_match(&name)),
                "{label} {name}"
            );
        }
        assert!(matched > 0, "{label}: no sample matches {pattern}");
    }
}

#[test]
fn only_what_every_match_holds_is_asked_of_a_name() {
    let of = |pattern| {
        let site = SiteRegex::new(pattern).unwrap();
        (String::from_utf8(site.suffix.into()).unwrap(), site.pairs)
    };
    let both = |a: &str, b: &str| pairs(a.as_bytes()) | pairs(b.as_bytes());
    assert_eq!(
        of(r"(^|\.)ads[0-9]+\.example\.com$"),
        (".example.com".into(), both("ads", ".example.com"))
    );
    assert_eq!(
        of(r"(^|\.)mirror\.(test|invalid)$"),
        (String::new(), pairs(b"mirror."))
    );
    assert_eq!(
        of(r"delta(epsilon)?zeta"),
        (String::new(), both("delta", "zeta"))
    );
    assert_eq!(of(r"\.test$|\.invalid$"), (String::new(), 0));
    assert_eq!(of(r"(?i)\.abc$"), (String::new(), 0));
    assert_eq!(of(r"(?m)abc$"), (String::new(), pairs(b"abc")));
}

#[test]
fn a_checked_list_matches_as_its_regexes_do_one_by_one() {
    assert_as_one_by_one("shapes", SHAPES);
}

#[test]
#[ignore = "reads the GeoSite.dat named by CONCORD_GEOSITE"]
fn every_geosite_category_matches_as_its_regexes_do_one_by_one() {
    let path = std::env::var_os("CONCORD_GEOSITE").expect("CONCORD_GEOSITE");
    let bytes = std::fs::read(path).unwrap();
    let categories = crate::geo::dat::testing::regexes_by_category(&bytes);
    let (mut regexes, mut checked) = (0, 0);
    for (code, patterns) in &categories {
        assert_as_one_by_one(code, patterns);
        regexes += patterns.len();
        checked += patterns
            .iter()
            .filter(|pattern| SiteRegex::new(pattern).unwrap().pairs != 0)
            .count();
    }
    println!(
        "{} categories with regexes, {regexes} regexes, {checked} with a check",
        categories.len()
    );
    assert!(regexes > 0);
}
