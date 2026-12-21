use std::{collections::BTreeMap, fs, path::Path};

const ALLOWED: &[(&str, usize)] = &[
    ("trp/build.rs", 1),
    ("trp/src/prepare.rs", 2),
    ("trp/src/skill_pack.rs", 1),
    ("trp/src/control/org_publish.rs", 1),
    ("trp/tests/org_publish.rs", 1),
    ("trp/tests/support/git.rs", 1),
    ("trp/tests/org_registries.rs", 1),
    ("trp/tests/org_import.rs", 1),
    ("trp/tests/skills.rs", 1),
    ("trp/tests/session.rs", 1),
];

fn scan(dir: &Path, crates: &Path, found: &mut BTreeMap<String, usize>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            if path.file_name().unwrap() != "target" {
                scan(&path, crates, found);
            }
        } else if path.extension().is_some_and(|e| e == "rs") {
            let count = fs::read_to_string(&path)
                .unwrap()
                .matches(concat!("Command::new(", "\"git\")"))
                .count();
            if count > 0 {
                let rel = path
                    .strip_prefix(crates)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                found.insert(rel, count);
            }
        }
    }
}

#[test]
fn git_is_started_only_where_inherited_git_variables_are_removed() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut found = BTreeMap::new();
    scan(crates, crates, &mut found);
    let allowed: BTreeMap<_, _> = ALLOWED.iter().map(|(f, n)| (f.to_string(), *n)).collect();
    let over: Vec<_> = found
        .iter()
        .filter(|(file, count)| allowed.get(*file).is_none_or(|max| *count > max))
        .collect();
    assert!(
        over.is_empty(),
        "New Git invocations {over:?} inherit GIT_DIR, GIT_INDEX_FILE and may write to the caller's repository.\
         Use prepare::repository_git or clean_git from skill_pack, \
         or remove all GIT_ variables before launching Git and record the count in ALLOWED."
    );
}
