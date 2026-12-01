use std::path::PathBuf;

pub fn root() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Parley")
}

pub fn profile_dir(account_id: &str) -> PathBuf {
    root().join("profiles").join(account_id)
}

pub fn shared_env_dir(proxy_key: &str) -> PathBuf {
    root().join("profiles").join("_shared").join(proxy_key)
}

pub fn state_path() -> PathBuf {
    root().join("state.toml")
}
