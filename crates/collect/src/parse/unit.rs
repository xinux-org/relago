// systemd unit names.

// The app of an app scope, `app-<launcher>-<app-id>-<random>.scope`, as
// GNOME `app-gnome-org.mozilla.firefox-4512.scope` is
// `org.mozilla.firefox`. A `-` inside an app ID is escaped as `\x2d`.
#[must_use]
pub fn app_id(unit: &str) -> Option<String> {
    let name = unit.strip_prefix("app-")?.strip_suffix(".scope")?;
    let (_launcher, rest) = name.split_once('-')?;
    let (app, _random) = rest.rsplit_once('-')?;
    (!app.is_empty()).then(|| app.replace("\\x2d", "-"))
}

// The unit with a template's instance removed, so all instances count as
// one: `foo@bar.service` is `foo@.service`.
#[must_use]
pub fn without_instance(unit: &str) -> String {
    match (unit.split_once('@'), unit.rfind('.')) {
        (Some((template, _)), Some(dot)) => {
            format!("{template}@{}", unit.get(dot..).unwrap_or_default())
        }
        _ => unit.to_owned(),
    }
}

// The unit's type: `service` for `foo.service`. Unit types are
// case-sensitive: `foo.SERVICE` is not a service.
#[must_use]
pub fn kind(unit: &str) -> Option<&str> {
    unit.rsplit_once('.').map(|(_, kind)| kind)
}

// Units that exist only for one command or session: `run-*.scope` from
// `systemd-run --scope`, and logind's `session-*.scope`.
#[must_use]
pub fn is_transient(unit: &str) -> bool {
    kind(unit) == Some("scope") && (unit.starts_with("run-") || unit.starts_with("session-"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_app_ids() {
        assert_eq!(
            app_id("app-gnome-org.mozilla.firefox-4512.scope").as_deref(),
            Some("org.mozilla.firefox")
        );
        assert_eq!(
            app_id("app-flatpak-org.gnome.Calculator-1234.scope").as_deref(),
            Some("org.gnome.Calculator")
        );
        assert_eq!(
            app_id("app-gnome-my\\x2dapp-77.scope").as_deref(),
            Some("my-app")
        );
        assert_eq!(app_id("xinux-case-mem-oomd.service"), None);
        assert_eq!(app_id("app-gnome-4512.scope"), None);
    }

    #[test]
    fn strips_instances() {
        assert_eq!(without_instance("getty@tty1.service"), "getty@.service");
        assert_eq!(without_instance("foo.service"), "foo.service");
    }

    #[test]
    fn knows_transient_units() {
        assert!(is_transient("run-p1538-i1539.scope"));
        assert!(is_transient("session-2.scope"));
        assert!(!is_transient("run-p1538-i1539.service"));
        assert!(!is_transient("app-gnome-firefox-1.scope"));
    }
}
