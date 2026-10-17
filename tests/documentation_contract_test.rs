use std::path::{Path, PathBuf};

fn repository_path(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(relative)
}

#[test]
fn architecture_references_existing_repository_paths() {
    let architecture = include_str!("../ARCHITECTURE.md");
    let paths = architecture
        .split('`')
        .enumerate()
        .filter(|(index, _)| index % 2 == 1)
        .map(|(_, value)| value)
        .filter(|value| {
            value.starts_with("src/")
                || value.starts_with("tests/")
                || value.starts_with("schemas/")
                || value.starts_with("benches/")
        });

    for path in paths {
        assert!(
            repository_path(path).exists(),
            "stale architecture path: {path}"
        );
    }
}

#[test]
fn public_docs_describe_current_language_and_output_contracts() {
    let architecture = include_str!("../ARCHITECTURE.md");
    let getting_started = include_str!("../book/src/getting-started.md");

    for language in [
        "Rust",
        "Python",
        "JavaScript",
        "TypeScript",
        "Go",
        "Solidity",
        "Nix",
    ] {
        assert!(architecture.contains(language), "missing {language}");
    }
    assert!(architecture.contains("incomplete, deprecated, and fail closed"));
    assert!(architecture.contains("canonical CLI JSON contract is v4"));
    assert!(getting_started.contains("Solidity `.sol`"));
    assert!(getting_started.contains("Nix `.nix`"));
    assert!(!architecture.contains("focused exclusively on Rust"));
}

#[derive(Debug, serde::Deserialize)]
struct PreCommitHook {
    id: String,
    language: String,
    entry: String,
    args: Vec<String>,
    pass_filenames: bool,
    require_serial: bool,
    files: String,
}

fn pre_commit_hooks() -> Vec<PreCommitHook> {
    serde_saphyr::from_str(include_str!("../.pre-commit-hooks.yaml"))
        .expect(".pre-commit-hooks.yaml must be a YAML list of hooks")
}

#[test]
fn pre_commit_hooks_manifest_exposes_validate_hooks() {
    let hooks = pre_commit_hooks();
    let ids: Vec<_> = hooks.iter().map(|hook| hook.id.as_str()).collect();
    assert_eq!(ids, ["debtmap", "debtmap-system"]);

    for (hook, language) in hooks.iter().zip(["rust", "system"]) {
        assert_eq!(hook.language, language);
        assert_eq!(hook.entry, "debtmap");
        assert_eq!(hook.args, ["validate", "."]);
        assert!(!hook.pass_filenames);
        assert!(hook.require_serial);
    }
}

#[test]
fn pre_commit_hooks_files_filter_matches_supported_sources() {
    let supported = [
        "rs", "py", "pyw", "js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts", "go", "sol",
    ];
    let ignored = ["README.md", "Cargo.toml", "src/lib.rs.bak", "notes.txt"];

    for hook in pre_commit_hooks() {
        let filter = regex::Regex::new(&hook.files).unwrap();
        assert!(filter.is_match(".debtmap.toml"));
        assert!(filter.is_match("nested/.debtmap.toml"));
        for ext in supported {
            assert!(filter.is_match(&format!("src/module.{ext}")), "{ext}");
        }
        for path in ignored {
            assert!(!filter.is_match(path), "{path}");
        }
    }
}

#[test]
fn public_docs_describe_pre_commit_consumption() {
    let readme = include_str!("../README.md");
    let validation_gates = include_str!("../book/src/validation-gates.md");
    assert!(readme.contains("repo: https://github.com/iepathos/debtmap"));
    assert!(readme.contains("id: debtmap"));
    assert!(readme.contains("id: debtmap-system"));
    assert!(validation_gates.contains(".pre-commit-config.yaml"));
    assert!(validation_gates.contains("id: debtmap"));
    assert!(readme.contains("fails the commit if `debtmap` is not on `PATH`"));
    assert!(validation_gates.contains(include_str!("../hooks/pre-commit").trim()));
    assert!(validation_gates.contains("Fails closed"));
}

#[cfg(unix)]
fn write_executable(path: &Path, contents: &str) {
    use std::os::unix::fs::PermissionsExt;

    std::fs::write(path, contents).unwrap();
    let mut permissions = std::fs::metadata(path).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions).unwrap();
}

#[cfg(unix)]
fn git(repo: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(repo)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .status()
        .unwrap_or_else(|error| panic!("failed to spawn git {args:?}: {error}"));
    assert!(status.success(), "git {args:?} exited {status}");
}

#[cfg(unix)]
fn init_repo(repo: &Path) {
    git(repo, &["init", "-q"]);
    git(
        repo,
        &[
            "-c",
            "user.email=debtmap@example.com",
            "-c",
            "user.name=debtmap",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-q",
            "-m",
            "init",
        ],
    );
}

#[cfg(unix)]
fn isolated_path(bin: Option<&Path>) -> String {
    let git = which::which("git").expect("git is required to test the hook");
    let git_dir = git.parent().expect("git has a parent directory");
    match bin {
        Some(bin) => format!("{}:{}:/usr/bin:/bin", bin.display(), git_dir.display()),
        None => format!("{}:/usr/bin:/bin", git_dir.display()),
    }
}

#[cfg(unix)]
fn run_hook(repo: &Path, path: &str, extra: &[(&str, &str)]) -> std::process::Output {
    let script = repo.join("pre-commit");
    write_executable(&script, include_str!("../hooks/pre-commit"));
    let mut command = std::process::Command::new(&script);
    command
        .current_dir(repo)
        .env("PATH", path)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE");
    for (key, value) in extra {
        command.env(key, value);
    }
    command
        .output()
        .unwrap_or_else(|error| panic!("failed to run hook: {error}"))
}

#[cfg(unix)]
fn install_fake_debtmap(repo: &Path) -> PathBuf {
    let bin = repo.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    write_executable(
        &bin.join("debtmap"),
        "#!/bin/sh\nprintf '%s\\n' \"$*\" > \"$DEBTMAP_ARGS_FILE\"\nexit \"$DEBTMAP_EXIT\"\n",
    );
    bin
}

#[cfg(unix)]
#[test]
fn raw_pre_commit_hook_fails_closed_when_debtmap_is_missing() {
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());

    let output = run_hook(repo.path(), &isolated_path(None), &[]);
    let stderr = String::from_utf8(output.stderr).unwrap();

    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("debtmap is not installed or not on PATH"),
        "{stderr}"
    );
    assert!(output.stdout.is_empty());
}

#[cfg(unix)]
#[test]
fn raw_pre_commit_hook_forwards_debtmap_exit_code() {
    let repo = tempfile::tempdir().unwrap();
    init_repo(repo.path());
    let bin = install_fake_debtmap(repo.path());
    let path = isolated_path(Some(&bin));

    for code in ["0", "3"] {
        let args_file = repo.path().join(format!("args-{code}"));
        let output = run_hook(
            repo.path(),
            &path,
            &[
                ("DEBTMAP_ARGS_FILE", args_file.to_str().unwrap()),
                ("DEBTMAP_EXIT", code),
            ],
        );
        let expected: i32 = code.parse().expect("exit code");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(expected), "{stderr}");
        assert_eq!(
            std::fs::read_to_string(&args_file).unwrap().trim(),
            "validate . -v"
        );
    }
}

#[cfg(unix)]
#[test]
fn raw_pre_commit_hook_skips_merge_and_rebase() {
    for head in ["MERGE_HEAD", "REBASE_HEAD"] {
        let repo = tempfile::tempdir().unwrap();
        init_repo(repo.path());
        let commit = std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(commit.status.success());
        let sha = String::from_utf8(commit.stdout).unwrap();
        std::fs::write(repo.path().join(".git").join(head), sha.trim()).unwrap();
        let bin = install_fake_debtmap(repo.path());
        let args_file = repo.path().join("args");
        let output = run_hook(
            repo.path(),
            &isolated_path(Some(&bin)),
            &[
                ("DEBTMAP_ARGS_FILE", args_file.to_str().unwrap()),
                ("DEBTMAP_EXIT", "9"),
            ],
        );

        assert_eq!(
            output.status.code(),
            Some(0),
            "{head}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !args_file.exists(),
            "{head}: debtmap must not run during an in-progress integration"
        );
    }
}
