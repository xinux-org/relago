// The stack trace systemd-coredump writes into `MESSAGE`:
//
//     Stack trace of thread 1416:
//     #0  0x00007dc6f43b9dcc __pthread_kill_implementation (libc.so.6 + 0x9fdcc)
//     #3  0x00005df2de96e142 n/a (/4g1z…-xinux-case-abort-0.1.0/bin/main + 0x1142)
//
// Store paths are printed without `/nix/store`; only the module's basename is
// kept, so that does not matter.

use relago_proto::Frame;

use crate::parse::nix::basename;

pub const MAX_FRAMES: usize = 30;

// The frames of the first thread, top first, as printed: not normalised
#[must_use]
pub fn frames(message: &str) -> Vec<Frame> {
    message
        .lines()
        .skip_while(|line| !line.starts_with("Stack trace of thread"))
        .skip(1)
        .map_while(frame)
        .take(MAX_FRAMES)
        .collect()
}

// `#N  0x<address> <function> (<module> + 0x<offset>)`.
fn frame(line: &str) -> Option<Frame> {
    let rest = line.trim().strip_prefix('#')?;
    let (_number, rest) = rest.split_once(char::is_whitespace)?;
    let (_address, rest) = rest.trim_start().split_once(' ')?;
    let (function, module) = rest.rsplit_once(" (")?;
    let module = module.strip_suffix(')')?.split(" + ").next()?;
    Some(Frame {
        function: known(function),
        module: known(module).map(|module| basename(&module).to_owned()),
    })
}

// `n/a` is systemd's "unknown".
fn known(text: &str) -> Option<String> {
    (!text.is_empty() && text != "n/a").then(|| text.to_owned())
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
    fn reads_the_first_thread() {
        let message = "Process 1416 (main) of user 995 dumped core.\n\
            \n\
            Module /4g1z-xinux-case-abort-0.1.0/bin/main without build-id.\n\
            Stack trace of thread 1416:\n\
            #0  0x00007dc6f43b9dcc __pthread_kill_implementation (libc.so.6 + 0x9fdcc)\n\
            #3  0x00005df2de96e142 n/a (/4g1z-xinux-case-abort-0.1.0/bin/main + 0x1142)\n\
            #10 0x0000638057250469 std::vector<int, std::allocator<int> >::at(unsigned long) (libfoo.so + 0x1b469)\n\
            \n\
            Stack trace of thread 1417:\n\
            #0  0x00007dc6f43b9dcc other (libc.so.6 + 0x1)\n\
            ELF object binary architecture: AMD x86-64";
        assert_eq!(
            frames(message),
            [
                frame(Some("__pthread_kill_implementation"), Some("libc.so.6")),
                frame(None, Some("main")),
                frame(
                    Some("std::vector<int, std::allocator<int> >::at(unsigned long)"),
                    Some("libfoo.so")
                ),
            ]
        );
    }

    #[test]
    fn unknown_module_is_none() {
        let message = "Stack trace of thread 1:\n#0  0x0000000000000000 n/a (n/a + 0x0)";
        assert_eq!(frames(message), [frame(None, None)]);
    }

    #[test]
    fn no_trace_no_frames() {
        assert_eq!(frames("Process 1 (x) of user 0 dumped core."), []);
    }

    #[test]
    fn keeps_at_most_thirty() {
        let lines = (0..40)
            .map(|n| format!("#{n} 0x1 f{n} (libx.so + 0x1)"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            frames(&format!("Stack trace of thread 1:\n{lines}")).len(),
            MAX_FRAMES
        );
    }
}
