//! Only the user's fixed argument vector crosses the process boundary.
use crate::git_runner::{shared, GitError};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(deserialize_with = "unique_commands")]
    commands: BTreeMap<String, Vec<String>>,
}

fn unique_commands<'de, D>(deserializer: D) -> Result<BTreeMap<String, Vec<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct Commands;
    impl<'de> serde::de::Visitor<'de> for Commands {
        type Value = BTreeMap<String, Vec<String>>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("commands with unique recipients")
        }

        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut map: M,
        ) -> Result<Self::Value, M::Error> {
            let mut commands = BTreeMap::new();
            while let Some((key, value)) = map.next_entry()? {
                if commands.insert(key, value).is_some() {
                    return Err(serde::de::Error::custom("duplicate wake recipient"));
                }
            }
            Ok(commands)
        }
    }
    deserializer.deserialize_map(Commands)
}

pub(super) struct Adapter {
    cwd: PathBuf,
    program: PathBuf,
    args: Vec<String>,
}

pub(super) enum Delivery {
    Sent,
    Unknown,
    Failed,
}

pub(super) fn home(var: &str, fallback: &str) -> Result<PathBuf, String> {
    std::env::var_os(var)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|s| !s.is_empty())
                .map(|p| PathBuf::from(p).join(fallback))
        })
        .filter(|p| p.is_absolute())
        .ok_or_else(|| format!("set an absolute {var} or HOME"))
}

/// Reject tracked configuration and programs even through a symlink or an inherited
/// working directory. Check both the spelling and the resolved path.
pub(super) fn outside(path: &Path) -> Result<(), String> {
    if !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("wake paths must be absolute without '..'".into());
    }
    for p in path.ancestors() {
        if p.file_name().is_some_and(|s| s == ".git" || s == ".stw")
            || p.join(".git")
                .try_exists()
                .map_err(|_| "cannot verify wake path")?
        {
            return Err("wake files and executables must be outside repositories".into());
        }
    }
    Ok(())
}

pub(super) fn trusted(path: &Path) -> Result<PathBuf, String> {
    trusted_by(path, crate::git_runner::effective_user_id())
}

fn trusted_by(path: &Path, owner: u32) -> Result<PathBuf, String> {
    outside(path.parent().ok_or("missing wake directory")?)?;
    let real = path
        .canonicalize()
        .map_err(|_| "cannot resolve wake file")?;
    outside(real.parent().ok_or("missing wake directory")?)?;
    let meta = std::fs::metadata(&real).map_err(|_| "cannot read wake file")?;
    if !meta.is_file()
        || meta.uid() != owner
        || meta.nlink() != 1
        || meta.permissions().mode() & 0o022 != 0
    {
        return Err("expected a regular wake file owned by the current user without group or public write permission".into());
    }
    Ok(real)
}

impl Adapter {
    pub fn load(agent: &str) -> Result<Self, String> {
        let file = home("XDG_CONFIG_HOME", ".config")?.join("stw/wake.json");
        let file = trusted(&file)
            .map_err(|_| "set a private command in your user configuration stw/wake.json, owned by the current user")?;
        let cwd = file.parent().ok_or("missing configuration directory")?;
        let parent = std::fs::metadata(cwd).map_err(|_| "cannot inspect wake directory")?;
        if parent.mode() & 0o022 != 0 {
            return Err("keep wake settings in a private directory".into());
        }
        let source = std::fs::read(&file).map_err(|_| "cannot read stw/wake.json")?;
        let mut cfg: Config = serde_json::from_slice(&source)
            .map_err(|_| "invalid stw/wake.json; expected commands by recipient")?;
        let argv = cfg
            .commands
            .remove(agent)
            .ok_or("no user wake command for this recipient")?;
        let (program, args) = argv.split_first().ok_or("empty wake command")?;
        if argv.iter().any(|s| s.contains('\0')) || !Path::new(program).is_absolute() {
            return Err("use a fixed argument list with an absolute wake executable".into());
        }
        let program = trusted(Path::new(program))?;
        if std::fs::metadata(&program)
            .map_err(|_| "cannot inspect adapter")?
            .permissions()
            .mode()
            & 0o111
            == 0
        {
            return Err("wake adapter is not executable".into());
        }
        Ok(Self {
            cwd: cwd.to_owned(),
            program,
            args: args.to_vec(),
        })
    }

    pub fn call(&self) -> Delivery {
        // A long-running watcher must not follow a replacement symlink or a new checkout.
        if trusted(&self.program).as_ref() != Ok(&self.program)
            || outside(&self.cwd).is_err()
            || self.cwd.canonicalize().ok().as_ref() != Some(&self.cwd)
        {
            return Delivery::Failed;
        }
        match shared().run_wake(&self.cwd, &self.program, &self.args) {
            Ok(true) => Delivery::Sent,
            Ok(false) | Err(GitError::NotFound | GitError::Spawn(_)) => Delivery::Failed,
            // A timeout or broken capture cannot prove that delivery failed.
            Err(_) => Delivery::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn wake_rejects_duplicate_recipients() {
        let json = br#"{"commands":{"agent":["/a"],"agent":["/b"]}}"#;
        assert!(serde_json::from_slice::<super::Config>(json).is_err());
        assert!(serde_json::from_slice::<super::Config>(
            br#"{"commands":{"a":["/a"],"b":["/b"]}}"#
        )
        .is_ok());
    }

    #[test]
    fn wake_requires_expected_owner_for_both_user_files() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        for name in ["config", "program"] {
            let path = dir.path().join(name);
            std::fs::write(&path, "fixture").unwrap();
            let owner = std::fs::metadata(&path).unwrap().uid();
            assert!(super::trusted_by(&path, owner).is_ok());
            let error = super::trusted_by(&path, owner.wrapping_add(1)).unwrap_err();
            assert!(error.contains("owned by the current user"), "{error}");
        }
    }

    #[test]
    fn wake_timeout_keeps_delivery_uncertain() {
        let dir = tempfile::tempdir().unwrap();
        let runner =
            crate::git_runner::Runner::from_env(vec![]).limits(crate::git_runner::Limits {
                timeout: std::time::Duration::from_millis(100),
                ..Default::default()
            });
        let result = runner.run_wake(
            dir.path(),
            std::path::Path::new("/bin/sleep"),
            &["10".to_owned()],
        );
        assert!(
            matches!(result, Err(super::GitError::Timeout { .. })),
            "{result:?}"
        );
    }
}
