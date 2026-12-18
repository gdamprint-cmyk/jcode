use super::*;
use serde_json::{Value, json};
use std::fs;

fn case() -> (tempfile::TempDir, Vec<String>, Value) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let mut commands = Vec::new();
    let mut scripts = BTreeMap::new();
    fs::create_dir_all(home.join(PROFILE).parent().unwrap()).unwrap();
    fs::create_dir_all(home.join("decisions")).unwrap();
    for file in ["decisions/a.py", "decisions/b.py", "decisions/common.py"] {
        let path = home.join(file);
        fs::write(&path, file).unwrap();
        scripts.insert(file.to_owned(), digest(file.as_bytes()));
        if !file.ends_with("common.py") {
            commands.push(
                format!(
                    "\"{}\" -S \"{}\"",
                    home.join("python.exe").display(),
                    path.display()
                )
                .replace('\\', "/"),
            );
        }
    }
    let phase = json!({"groups":[2],"scripts":scripts,"commands_sha256":digest(commands.join("\0").as_bytes())});
    let profile = json!({"version":1,"pre_tool":phase,"post_tool_feedback":phase});
    (dir, commands, profile)
}

#[test]
fn profile_locks_commands_order_and_transitive_files() {
    let (dir, mut commands, profile) = case();
    let home = dir.path();
    assert!(reviewed(home, "pre_tool", &commands).is_none());
    fs::write(home.join(PROFILE), profile.to_string()).unwrap();
    assert_eq!(reviewed(home, "pre_tool", &commands), Some(vec![2]));
    assert_eq!(
        reviewed(home, "post_tool_feedback", &commands),
        Some(vec![2])
    );
    assert!(reviewed(home, "pre_tool_transform", &commands).is_none());
    commands.reverse();
    assert!(reviewed(home, "pre_tool", &commands).is_none());
    commands.reverse();
    fs::write(home.join("decisions/common.py"), "local edit").unwrap();
    assert!(reviewed(home, "post_tool_feedback", &commands).is_none());
    fs::write(home.join("decisions/common.py"), "decisions/common.py").unwrap();
    fs::write(home.join("decisions/a.py"), "edited").unwrap();
    assert!(reviewed(home, "pre_tool", &commands).is_none());
}

#[test]
fn malformed_plans_never_select_a_subset_or_escape_the_hook_directory() {
    let (dir, commands, profile) = case();
    let home = dir.path();
    let check = |p: Value| {
        fs::write(home.join(PROFILE), p.to_string()).unwrap();
        assert!(reviewed(home, "pre_tool", &commands).is_none());
    };
    for groups in [
        json!([1]),
        json!([0, 2]),
        json!([2, 1]),
        json!([5]),
        json!([]),
    ] {
        let mut p = profile.clone();
        p["pre_tool"]["groups"] = groups;
        check(p);
    }
    let mut missing = profile.clone();
    missing["pre_tool"]["scripts"]
        .as_object_mut()
        .unwrap()
        .remove("decisions/a.py");
    check(missing);
    let mut future = profile.clone();
    future["version"] = json!(2);
    check(future);
    for name in [
        "decisions/../../x.py",
        "/a.py",
        "decisions/a.py:secret",
        r"decisions/..\x.py",
        "x/a.py",
        "selflearn/.py",
    ] {
        assert!(!script_name(name));
    }
}

#[test]
fn one_session_gets_the_extra_parallelism_and_drop_returns_it() {
    let permit = SLOT.try_acquire().unwrap();
    let mut plan = Plan {
        _permit: permit,
        sizes: vec![4, 1, 3].into_iter(),
    };
    assert!(SLOT.try_acquire().is_err());
    assert_eq!(plan.width(), Some(4));
    assert_eq!(plan.width(), Some(1));
    assert_eq!(plan.width(), Some(3));
    assert_eq!(plan.width(), None);
    drop(plan);
    assert!(SLOT.try_acquire().is_ok());
}
