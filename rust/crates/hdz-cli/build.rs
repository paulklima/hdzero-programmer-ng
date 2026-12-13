//! Version string with the commit, so run logs and `--version` show which build ran.
//! `HDZ_GIT_SHA` comes from the Makefile (`git describe`, may end in `-dirty`); in GitHub Actions
//! `GITHUB_SHA` is used. Without either: "dev build".

fn main() {
    println!("cargo:rerun-if-env-changed=HDZ_GIT_SHA");
    println!("cargo:rerun-if-env-changed=GITHUB_SHA");
    let commit = std::env::var("HDZ_GIT_SHA")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::env::var("GITHUB_SHA")
                .ok()
                .map(|s| s.chars().take(7).collect())
        })
        .filter(|s: &String| s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        .unwrap_or_else(|| "dev build".into());
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    println!("cargo:rustc-env=HDZ_LONG_VERSION={version} ({commit})");
}
