// Stack frame normalisation (ADR 0013 §5): what a frame contributes to a
// fingerprint, so the same bug gives the same value across builds.

use crate::Frame;

/// Crash-handling code at the top of a stack: the real frames are below it.
const CRASH_HANDLING: &[&str] = &[
    "abort",
    "raise",
    "__pthread_kill_implementation",
    "__pthread_kill_internal",
    "pthread_kill",
    "__GI_abort",
    "__GI_raise",
    "__assert_fail",
    "__assert_fail_base",
    "rust_panic",
    "__restore_rt",
];
const CRASH_HANDLING_PREFIXES: &[&str] = &[
    "g_assertion_message",
    "g_log_",
    "std::panicking::",
    "core::panicking::",
];

/// Start-up code of the C library and the dynamic loader.
const START_UP: &[&str] = &["_start", "__libc_start_main", "__libc_start_call_main"];

/// What each frame contributes to a fingerprint, top first.
///
/// A symbolised frame gives its function name without template or generic
/// arguments, parameters, symbol versions or Rust hashes; an unsymbolised
/// frame its module basename. Crash-handling frames at the top and start-up
/// frames are left out, and so are frames with neither function nor module.
#[must_use]
pub fn normalise(frames: &[Frame]) -> Vec<String> {
    frames
        .iter()
        .filter_map(contribution)
        .skip_while(|name| is_crash_handling(name))
        .filter(|name| !START_UP.contains(&name.as_str()))
        .collect()
}

fn contribution(frame: &Frame) -> Option<String> {
    frame
        .function
        .as_deref()
        .map(function_name)
        .filter(|name| !name.is_empty())
        .or_else(|| frame.module.clone())
}

fn is_crash_handling(name: &str) -> bool {
    CRASH_HANDLING.contains(&name)
        || CRASH_HANDLING_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

/// `std::vector<int>::at(unsigned long)` is `std::vector::at`;
/// `__libc_start_main@@GLIBC_2.34` is `__libc_start_main`;
/// `app::run::h1a2b3c4d5e6f7a8b` is `app::run`.
fn function_name(function: &str) -> String {
    let unversioned = function.split('@').next().unwrap_or(function);
    let mut depth = 0_u32;
    let mut name = String::with_capacity(unversioned.len());
    for c in unversioned.chars() {
        match c {
            '<' => depth = depth.saturating_add(1),
            '>' => depth = depth.saturating_sub(1),
            // Parameters start at the first `(` outside template arguments.
            '(' if depth == 0 => break,
            _ if depth == 0 => name.push(c),
            _ => {}
        }
    }
    let name = name.trim();
    match name.rsplit_once("::h") {
        Some((path, hash)) if hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()) => {
            path.to_owned()
        }
        _ => name.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(function: Option<&str>, module: Option<&str>) -> Frame {
        Frame {
            function: function.map(str::to_owned),
            module: module.map(str::to_owned),
        }
    }

    #[test]
    fn strips_what_changes_between_builds() {
        let cases = [
            (
                "std::vector<int, std::allocator<int> >::at(unsigned long)",
                "std::vector::at",
            ),
            ("__libc_start_main@@GLIBC_2.34", "__libc_start_main"),
            ("app::run::h1a2b3c4d5e6f7a8b", "app::run"),
            ("<T as core::fmt::Debug>::fmt", "::fmt"),
            ("main", "main"),
        ];
        let wrong: Vec<_> = cases
            .iter()
            .filter(|(input, expected)| function_name(input) != *expected)
            .collect();
        assert!(wrong.is_empty(), "{wrong:?}");
    }

    #[test]
    fn skips_crash_handling_at_the_top_and_start_up_anywhere() {
        // The abort fixture, as recorded.
        let frames = [
            frame(Some("__pthread_kill_implementation"), Some("libc.so.6")),
            frame(Some("raise"), Some("libc.so.6")),
            frame(Some("abort"), Some("libc.so.6")),
            frame(None, Some("main")),
            frame(Some("__libc_start_call_main"), Some("libc.so.6")),
            frame(Some("__libc_start_main@@GLIBC_2.34"), Some("libc.so.6")),
            frame(None, Some("main")),
        ];
        assert_eq!(normalise(&frames), ["main", "main"]);
    }

    #[test]
    fn keeps_abort_below_the_top() {
        let frames = [
            frame(Some("handler"), None),
            frame(Some("abort"), Some("libc.so.6")),
        ];
        assert_eq!(normalise(&frames), ["handler", "abort"]);
    }

    #[test]
    fn drops_frames_with_nothing_known() {
        assert_eq!(
            normalise(&[frame(None, None), frame(None, Some("libx.so"))]),
            ["libx.so"]
        );
    }
}
