// SPDX-License-Identifier: EUPL-1.2

//! shell completions and man pages for [`pound`] commands
//!
//! # completions
//!
//! call [`handle`] first thing in `main`. a shell's completion script runs the
//! program with `COMPLETE` set, and [`handle`] answers and exits before the
//! program does anything else. completion runs pound's own parser over the
//! line, so it agrees with what the program will accept, and an arg's
//! `#[pound(complete = ...)]` completer sees every other arg already typed.
//!
//! ```no_run
//! use pound::Parse;
//!
//! #[derive(Parse)]
//! struct Grab {
//!     url: Vec<String>,
//! }
//!
//! caress::handle(Grab::SPEC);
//! let grab = Grab::parse();
//! ```
//!
//! users register completion by sourcing the script the program prints when
//! `COMPLETE` names a shell and no words follow.
//!
//! | shell      | setup                                                                                                  |
//! |------------|--------------------------------------------------------------------------------------------------------|
//! | bash       | `source <(COMPLETE=bash grab)`                                                                         |
//! | zsh        | `COMPLETE=zsh grab > ~/.zfunc/_grab`, with it in `fpath`                                               |
//! | fish       | `COMPLETE=fish grab \| source`                                                                         |
//! | nu         | `COMPLETE=nu grab \| save grab.nu`, then `source` it                                                   |
//! | elvish     | `eval (env COMPLETE=elvish grab \| slurp)`                                                             |
//! | powershell | `$env:COMPLETE='powershell'; grab \| Out-String \| Invoke-Expression`, then `Remove-Item Env:COMPLETE` |
//!
//! packagers can write the same scripts at build time with [`Shell::script`]
//! and install them with the other completion files.
//!
//! # startup
//!
//! every TAB runs the program, so its startup is the completion latency.
//! answering takes caress about 10 µs. the rest is the process itself,
//! measured on x86-64 Linux at about 180 µs for exec and the Rust runtime,
//! plus about 350 µs more when the binary is dynamically linked, for the
//! loader to resolve glibc. two things keep it short.
//!
//! - call [`handle`] before anything else in `main`. config loading, logging
//!   setup, or a lock taken earlier lands on every TAB.
//! - link the binary statically when completion latency matters, with
//!   `RUSTFLAGS='-C target-feature=+crt-static'` or a musl target, or
//!   `pkgsStatic` in nix. that took a full bash TAB from 0.9 ms to 0.55 ms.
//!
//! # man pages
//!
//! [`man::pages`] renders an mdoc page for the command and each subcommand.
//! [`handle`] also writes them when `CARESS_MAN` names a directory (using
//! `CARESS_MAN_DATE` or `$Mdocdate$`).

extern crate alloc;

mod engine;
pub mod man;
mod shell;

use std::{
    env::{
        args_os,
        var,
        var_os,
    },
    ffi::OsStr,
    fs,
    io::{
        self,
        Write as _,
        stderr,
        stdout,
    },
    path::Path,
    process::exit,
};

pub use engine::{
    Completions,
    Fallback,
    Line,
};
use pound::spec::CommandSpec;
pub use shell::{
    Shell,
    UnknownShell,
};

/// answer a completion or man-page request and exit
///
/// handles `COMPLETE` (see [`Request::from_env`]) and `CARESS_MAN` (writing
/// [`man::pages`] into the named directory, using `CARESS_MAN_DATE` or
/// `$Mdocdate$`). returns without doing anything when neither is active.
#[expect(
    clippy::exit,
    reason = "completion and man-page requests must exit before application startup"
)]
pub fn handle(spec: &CommandSpec) {
    let code = if let Some(request) = Request::from_env(spec) {
        match request {
            Ok(parsed) => i32::from(stdout().write_all(parsed.answer(spec).as_bytes()).is_err()),
            Err(error) => {
                let _write_result = writeln!(stderr(), "error: {error}");
                2
            },
        }
    } else if let Some(dir) = var_os("CARESS_MAN").filter(|value| !value.is_empty() && value != "0")
    {
        match write_man(spec, Path::new(&dir)) {
            Ok(()) => 0,
            Err(error) => {
                let _write_result = writeln!(stderr(), "error: {error}");
                2
            },
        }
    } else {
        return;
    };
    exit(code);
}

fn write_man(spec: &CommandSpec, dir: &Path) -> io::Result<()> {
    let date = var("CARESS_MAN_DATE")
        .ok()
        .filter(|value| !value.is_empty());
    let rendered = man::pages(spec, date.as_deref().unwrap_or("$Mdocdate$"));
    fs::create_dir_all(dir)?;
    for page in rendered {
        fs::write(dir.join(page.file_name()), page.content)?;
    }
    Ok(())
}

/// what a shell asked the program for
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Request {
    /// the shell's registration script, for the name the program ran as
    Script { shell: Shell, program: String },
    /// candidates for the word under the cursor
    Complete { shell: Shell, line: Line },
}

impl Request {
    /// the request `COMPLETE` and the process arguments make, or `None` when
    /// `COMPLETE` is unset, empty, or `0`. a program run without a name is
    /// named after `spec`.
    #[must_use]
    pub fn from_env(spec: &CommandSpec) -> Option<Result<Self, UnknownShell>> {
        let shell_name = var_os("COMPLETE").filter(|value| !value.is_empty() && value != "0")?;
        let parsed_shell = match shell_name.to_string_lossy().parse::<Shell>() {
            Ok(parsed) => parsed,
            Err(error) => return Some(Err(error)),
        };

        let mut arguments = args_os();
        let program = arguments
            .next()
            .and_then(|arg0| program_name(&arg0))
            .unwrap_or_else(|| spec.name.to_owned());
        let rest = arguments.map(|arg| arg.to_string_lossy().into_owned());
        let cursor = var("COMPLETE_INDEX")
            .ok()
            .and_then(|index| index.parse().ok());
        Some(Ok(Self::from_args(parsed_shell, program, rest, cursor)))
    }

    /// the request in the arguments after the program name, a line after
    /// `--` and the script otherwise. the word at `cursor`, or else the last,
    /// is under the cursor.
    #[must_use]
    pub fn from_args(
        shell: Shell,
        program: String,
        args: impl IntoIterator<Item = String>,
        cursor: Option<usize>,
    ) -> Self {
        let mut arguments = args.into_iter();
        if arguments.next().as_deref() != Some("--") {
            return Self::Script { shell, program };
        }

        let mut words = arguments.collect::<Vec<_>>();
        let typed = match cursor {
            Some(at) => {
                let typed = words.get(at).cloned().unwrap_or_default();
                words.truncate(at);
                typed
            },
            None => words.pop().unwrap_or_default(),
        };
        Self::Complete {
            shell,
            line: Line::new(words, typed),
        }
    }

    /// what to print for the shell, completing against `spec`
    #[must_use]
    pub fn answer(&self, spec: &CommandSpec) -> String {
        match self {
            Self::Script { shell, program } => shell.script(program),
            Self::Complete { shell, line } => shell.render(&line.complete(spec)),
        }
    }
}

fn program_name(arg0: &OsStr) -> Option<String> {
    let name = Path::new(arg0).file_name()?.to_string_lossy();
    (!name.is_empty()).then(|| name.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_after_dashes_are_a_line_with_the_cursor_last() {
        let args = ["--", "open", "db"].map(String::from);
        let request = Request::from_args(Shell::Fish, "vault".to_owned(), args, None);
        let line = Line::new(vec!["open".to_owned()], "db".to_owned());
        assert_eq!(request, Request::Complete {
            shell: Shell::Fish,
            line,
        });
        let script = Request::from_args(Shell::Fish, "vault".to_owned(), [], None);
        assert_eq!(script, Request::Script {
            shell:   Shell::Fish,
            program: "vault".to_owned(),
        });
    }
}
