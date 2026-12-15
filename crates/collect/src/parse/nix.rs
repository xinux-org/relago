// Packages from Nix store paths.

use relago_proto::Package;

// The package of a path under `/nix/store/<hash>-<name>-<version>/`. The
// version starts at the first `-` followed by a digit, as in nixpkgs.
#[must_use]
pub fn package(path: &str) -> Option<Package> {
    let dir = path.strip_prefix("/nix/store/")?.split('/').next()?;
    let (hash, name_version) = dir.split_once('-')?;
    if hash.len() != 32 {
        return None;
    }
    let at = name_version
        .match_indices('-')
        .map(|(index, _)| index)
        .find(|&index| {
            name_version
                .get(index.saturating_add(1)..)
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
        })?;
    let (name, version) = name_version.split_at_checked(at)?;
    Some(Package {
        name: name.to_owned(),
        version: version.strip_prefix('-')?.to_owned(),
    })
}

// The last component of a path.
#[must_use]
pub fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "v92177w5zmmjp45kb3siqmvxb04nicwx";

    fn pkg(name: &str, version: &str) -> Package {
        Package {
            name: name.to_owned(),
            version: version.to_owned(),
        }
    }

    #[test]
    fn splits_name_and_version() {
        let cases = [
            (
                "xinux-case-segfault-debug-0.1.0",
                Some(pkg("xinux-case-segfault-debug", "0.1.0")),
            ),
            ("segfault.c-0.0.1", Some(pkg("segfault.c", "0.0.1"))),
            ("firefox-131.0", Some(pkg("firefox", "131.0"))),
            ("gnome-shell-47.2-dev", Some(pkg("gnome-shell", "47.2-dev"))),
            ("hello", None),
        ];
        let wrong: Vec<_> = cases
            .iter()
            .filter(|(dir, expected)| {
                package(&format!("/nix/store/{HASH}-{dir}/bin/x")) != *expected
            })
            .map(|(dir, _)| dir)
            .collect();
        assert!(wrong.is_empty(), "{wrong:?}");
    }

    #[test]
    fn needs_a_store_path() {
        assert_eq!(package("/usr/bin/firefox-131.0"), None);
        assert_eq!(package("/nix/store/short-firefox-131.0/bin/firefox"), None);
    }

    #[test]
    fn basename_is_the_last_component() {
        assert_eq!(basename("/nix/store/x-y/bin/main"), "main");
        assert_eq!(basename("libc.so.6"), "libc.so.6");
    }
}
