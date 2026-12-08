//! The `exec` interceptor (gjc port 7, 2026-12-08): an `exec` call whose
//! command does what one of the loop's own tools does is refused, and the
//! refusal names the tool. The loop's tools are bounded, skip ignored
//! files, and their results take part in clearing (a `read` an `edit`
//! later invalidates is cleared first), which a `cat` through `exec` does
//! not.
//!
//! Ported from gjc's `packages/coding-agent/src/tools/bash-interceptor.ts`
//! and its rules (`config/settings-schema.ts:296-333`, MIT, Yeachan-Heo and
//! Gajae Code Contributors): `cat`/`head`/`tail`/`less`/`more` go to
//! `read`, `grep`/`rg`/`ag`/`ack` to `grep`, `find`/`fd`/`locate` with a
//! name or type filter to `find`, and in-place `sed`, `perl` and `awk` to
//! `edit`.
//!
//! Fixed relative to gjc, which matches regexes over a shell line:
//! - The rules run in order and the first wins, so `cat <<EOF > out.txt`
//!   hit the `cat` rule and was told to use `read` (the write rule never
//!   ran). Here there is no shell, so no redirection or heredoc exists to
//!   misread, and the redirection rule has nothing to match.
//! - `perl\s+.*-[pn]?i` matched `-i` anywhere in the line, so `perl s.pl
//!   --input x` was refused. Here only perl's own option clusters before
//!   the script are read, and `-i` must be one of their flags.
//! - `sed\s+(-i|--in-place)` saw `-i` only as the first argument, so `sed
//!   -E -i 's/a/b/' f` ran. Here every sed option is read (GNU sed takes
//!   options anywhere), including clusters such as `-Ei` and `-i.bak`.
//! - The command is `argv[0]`'s file name, so `/usr/bin/cat` is `cat`.

/// The refusal for an `exec` argv that a loop tool should serve, or `None`
/// when the command may run.
pub fn redirect(argv: &[String]) -> Option<String> {
    let head = argv.first()?;
    let name = head.rsplit('/').next().unwrap_or(head);
    let args = &argv[1..];
    let (tool, why) = match name {
        "cat" | "head" | "tail" | "less" | "more" if args.iter().any(|a| !a.starts_with('-')) => (
            "read",
            "it numbers the lines, reads any window with offset and limit, and its footer \
             gives the file's length",
        ),
        "grep" | "egrep" | "fgrep" | "rg" | "ripgrep" | "ag" | "ack" => (
            "grep",
            "it skips ignored files, searches literally or with regex: true, and pages \
             with skip",
        ),
        "find" | "fd" | "locate" if args.iter().any(|a| FIND_FILTERS.contains(&a.as_str())) => {
            ("find", "it skips ignored files and its output is bounded")
        }
        "sed" | "gsed" if sed_in_place(args) => ("edit", IN_PLACE),
        "perl" if perl_in_place(args) => ("edit", IN_PLACE),
        "awk" | "gawk" if awk_in_place(args) => ("edit", IN_PLACE),
        _ => return None,
    };
    Some(format!(
        "exec refused: `{name}` does what the {tool} tool does; use {tool}: {why}. The \
         command was not run"
    ))
}

const IN_PLACE: &str = "it matches the text it replaces exactly, refuses an ambiguous match, \
                        and applies all edits or none";

/// gjc's filter flags for `find`/`fd` (`settings-schema.ts:310`).
const FIND_FILTERS: [&str; 6] = ["-name", "-iname", "-type", "--type", "-glob", "--glob"];

/// GNU sed: `-i[SUFFIX]`, `--in-place[=SUFFIX]`, or a short cluster with
/// `i` (`-Ei`, `-ni`). In a cluster, `e` and `f` take the rest as their
/// argument, and `l` takes a number, so an `i` after them is not a flag.
fn sed_in_place(args: &[String]) -> bool {
    let mut skip_next = false;
    for a in args {
        if std::mem::take(&mut skip_next) {
            continue;
        }
        if a == "--" {
            return false;
        }
        if a == "--in-place" || a.starts_with("--in-place=") {
            return true;
        }
        if a == "--expression" || a == "--file" {
            skip_next = true;
            continue;
        }
        let Some(cluster) = a.strip_prefix('-') else {
            continue;
        };
        if cluster.is_empty() || cluster.starts_with('-') {
            continue;
        }
        for (k, c) in cluster.char_indices() {
            match c {
                'i' => return true,
                'e' | 'f' | 'l' => {
                    // The argument is the cluster's rest, or the next arg.
                    skip_next = k + 1 == cluster.len();
                    break;
                }
                _ => {}
            }
        }
    }
    false
}

/// perl: an option cluster before the script with an `-i` flag (`-i`,
/// `-pi`, `-i.bak`, `-pi.bak`). `-e`/`-E` take the next argument when the
/// cluster ends with them; `-I`, `-M`, `-m`, `-x`, `-d`, `-D`, `-C`, `-l`
/// and `-0` take the cluster's rest. The first argument that is not an
/// option is the script, and what follows is its own.
fn perl_in_place(args: &[String]) -> bool {
    let mut skip_next = false;
    for a in args {
        if std::mem::take(&mut skip_next) {
            continue;
        }
        if a == "--" {
            return false;
        }
        let Some(cluster) = a.strip_prefix('-') else {
            return false;
        };
        for (k, c) in cluster.char_indices() {
            match c {
                'i' => return true,
                'e' | 'E' => {
                    skip_next = k + 1 == cluster.len();
                    break;
                }
                'I' | 'M' | 'm' | 'x' | 'd' | 'D' | 'C' | 'l' | '0' => break,
                _ => {}
            }
        }
    }
    false
}

/// gawk's in-place extension: `-i inplace`, `-iinplace`, `--include
/// inplace`, `--include=inplace`.
fn awk_in_place(args: &[String]) -> bool {
    args.windows(2)
        .any(|w| (w[0] == "-i" || w[0] == "--include") && w[1] == "inplace")
        || args
            .iter()
            .any(|a| a == "-iinplace" || a == "--include=inplace")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(line: &str) -> Vec<String> {
        line.split_whitespace().map(String::from).collect()
    }

    fn tool(line: &str) -> Option<&'static str> {
        let r = redirect(&argv(line))?;
        ["read", "grep", "find", "edit"]
            .into_iter()
            .find(|t| r.contains(&format!("use {t}:")))
    }

    /// gjc's default rules, as argv.
    #[test]
    fn ported_gjc_rules() {
        assert_eq!(tool("cat src/a.rs"), Some("read"));
        assert_eq!(tool("head -n 20 src/a.rs"), Some("read"));
        assert_eq!(tool("tail -n 5 log.txt"), Some("read"));
        assert_eq!(tool("grep -rn foo src"), Some("grep"));
        assert_eq!(tool("rg foo"), Some("grep"));
        assert_eq!(tool("find . -name *.rs"), Some("find"));
        assert_eq!(tool("fd --type f"), Some("find"));
        assert_eq!(tool("sed -i s/a/b/ f"), Some("edit"));
        assert_eq!(tool("perl -pi -e s/a/b/ f"), Some("edit"));
        assert_eq!(tool("awk -i inplace {print} f"), Some("edit"));
        // What gjc lets run, this lets run.
        assert_eq!(tool("find . -newer x"), None);
        assert_eq!(tool("sed -n 1,5p f"), None);
        assert_eq!(tool("cargo test"), None);
        assert_eq!(tool("git grep foo"), None);
        assert_eq!(tool("cat"), None);
    }

    /// FIX vs gjc: `-i` must be perl's own flag, before the script.
    #[test]
    fn pinned_fix_perl_needs_its_own_i_flag() {
        assert_eq!(tool("perl s.pl --input x"), None);
        assert_eq!(tool("perl -Ilib s.pl -i"), None);
        // perl reads switches after `-e CODE`; a plain argument ends them.
        assert_eq!(tool("perl -e print -i f"), Some("edit"));
        assert_eq!(tool("perl -e print x -i"), None);
        assert_eq!(tool("perl -i.bak -pe s/a/b/ f"), Some("edit"));
        assert_eq!(tool("perl -pi.bak -e s/a/b/ f"), Some("edit"));
        assert_eq!(tool("perl -ne print f"), None);
    }

    /// FIX vs gjc: sed's in-place flag anywhere among its options.
    #[test]
    fn pinned_fix_sed_in_place_anywhere() {
        assert_eq!(tool("sed -E -i s/a/b/ f"), Some("edit"));
        assert_eq!(tool("sed -Ei s/a/b/ f"), Some("edit"));
        assert_eq!(tool("sed s/a/b/ -i f"), Some("edit"));
        assert_eq!(tool("sed --in-place=.bak s/a/b/ f"), Some("edit"));
        // `e` takes its argument: an `i` inside the script is not a flag.
        assert_eq!(tool("sed -es/i/x/ f"), None);
        assert_eq!(tool("sed -e -i f"), None);
    }

    /// The command is argv[0]'s file name.
    #[test]
    fn a_full_path_is_its_name() {
        assert_eq!(tool("/usr/bin/cat a.rs"), Some("read"));
        let r = redirect(&argv("/bin/grep x")).expect("refused");
        assert!(
            r.starts_with("exec refused: `grep` does what the grep tool does"),
            "{r}"
        );
        assert!(r.ends_with("The command was not run"));
    }
}
