use std::path::PathBuf;

use hadal_core::tools::{default_registry, screen};

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let p = std::env::temp_dir().join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn screen_tools_install_helper_and_specs() {
    let tmp = TempDir::new("hadal-screen");
    let registry = screen::register(default_registry(), tmp.path(), "800x600").unwrap();
    let helper = tmp.path().join("runtime/xtest_helper.py");
    assert!(helper.exists(), "helper not written");
    let names = registry.names();
    for expected in [
        "screen_capture",
        "screen_click",
        "screen_type",
        "screen_key",
    ] {
        assert!(
            names.contains(&expected.to_string()),
            "missing {expected}: {names:?}"
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&helper).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }
}
