//! The questions that the installer asks a person.
//!
//! The questions read the controlling terminal, not the standard input, so a
//! piped script can still answer nothing and be refused, while an operator at a
//! terminal gets the walkthrough. A password is read with the echo turned off,
//! and the echo is restored on every path, including an error.
//!
//! On a host without a controlling terminal the installer never prompts: it
//! takes every answer from a flag, which is what a service and a test need.

use std::io::{BufRead, BufReader, Write};

use aerie_core::{AerieError, Result};

/// The controlling terminal, when there is one.
pub struct Prompter {
    #[cfg(unix)]
    terminal: std::fs::File,
    #[cfg(not(unix))]
    terminal: std::io::Stdin,
}

impl Prompter {
    /// Opens the controlling terminal.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] when the host has no controlling
    /// terminal, so an operator does not sit in front of a prompt that cannot
    /// appear.
    pub fn open() -> Result<Self> {
        #[cfg(unix)]
        {
            let terminal = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/tty")
                .map_err(|e| {
                    AerieError::Config(format!(
                        "no terminal to ask on ({e}); pass the flags, or --non-interactive"
                    ))
                })?;
            Ok(Self { terminal })
        }
        #[cfg(not(unix))]
        {
            Ok(Self {
                terminal: std::io::stdin(),
            })
        }
    }

    /// Returns true when a question can be asked.
    #[must_use]
    pub fn is_available() -> bool {
        #[cfg(unix)]
        {
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/tty")
                .is_ok()
        }
        #[cfg(not(unix))]
        {
            true
        }
    }

    /// Asks one question and returns the answer, or the default for an empty
    /// line.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] when the terminal cannot be read or
    /// written.
    pub fn ask(&mut self, question: &str, default: &str) -> Result<String> {
        self.write(&format!("{question} [{default}]: "))?;
        let line = self.readline()?;
        let answer = line.trim();
        if answer.is_empty() {
            Ok(default.to_owned())
        } else {
            Ok(answer.to_owned())
        }
    }

    /// Asks a yes or no question.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] when the answer is not yes or no, so a
    /// typo cannot pick the unsafe answer.
    pub fn ask_yes_no(&mut self, question: &str, default_yes: bool) -> Result<bool> {
        let default = if default_yes { "Y/n" } else { "y/N" };
        loop {
            self.write(&format!("{question} [{default}]: "))?;
            let line = self.readline()?;
            match parse_yes_no(&line, default_yes) {
                Some(answer) => return Ok(answer),
                None => self.write("Please answer y or n.\n")?,
            }
        }
    }

    /// Asks for a port.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] when the answer is not a port number, or
    /// when it is zero.
    pub fn ask_port(&mut self, question: &str, default: u16) -> Result<u16> {
        loop {
            let answer = self.ask(question, &default.to_string())?;
            match parse_port(&answer) {
                Ok(port) => return Ok(port),
                Err(error) => self.write(&format!("{error}\n"))?,
            }
        }
    }

    /// Reads a password with the echo turned off.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] when the terminal cannot be read, when
    /// the echo cannot be turned off, or when the answer is empty.
    pub fn password(&mut self, question: &str) -> Result<String> {
        self.write(&format!("{question}: "))?;
        let answer = self.read_hidden()?;
        self.write("\n")?;
        if answer.is_empty() {
            return Err(AerieError::Config(
                "the password is empty; the owner needs a password".to_owned(),
            ));
        }
        Ok(answer)
    }

    #[cfg(unix)]
    fn read_hidden(&mut self) -> Result<String> {
        use rustix::termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr};

        let saved = tcgetattr(&self.terminal)
            .map_err(|e| AerieError::Config(format!("read the terminal mode: {e}")))?;
        let mut quiet = saved.clone();
        quiet.local_modes.remove(LocalModes::ECHO);
        tcsetattr(&self.terminal, OptionalActions::Now, &quiet)
            .map_err(|e| AerieError::Config(format!("turn the echo off: {e}")))?;

        let answer = self.readline();
        let restored = tcsetattr(&self.terminal, OptionalActions::Now, &saved)
            .map_err(|e| AerieError::Config(format!("turn the echo back on: {e}")));
        let line = answer?;
        restored?;
        Ok(line.trim_end_matches(['\n', '\r']).to_owned())
    }

    #[cfg(not(unix))]
    fn read_hidden(&mut self) -> Result<String> {
        Err(AerieError::Config(
            "this host cannot hide a password; pass --password-file <path>".to_owned(),
        ))
    }

    #[cfg(unix)]
    fn write(&mut self, text: &str) -> Result<()> {
        self.terminal
            .write_all(text.as_bytes())
            .and_then(|()| self.terminal.flush())
            .map_err(|e| AerieError::Config(format!("write to the terminal: {e}")))
    }

    #[cfg(not(unix))]
    fn write(&mut self, text: &str) -> Result<()> {
        let mut out = std::io::stdout();
        out.write_all(text.as_bytes())
            .and_then(|()| out.flush())
            .map_err(|e| AerieError::Config(format!("write to the terminal: {e}")))
    }

    #[cfg(unix)]
    fn readline(&mut self) -> Result<String> {
        let mut line = String::new();
        BufReader::new(&self.terminal)
            .read_line(&mut line)
            .map_err(|e| AerieError::Config(format!("read the terminal: {e}")))?;
        Ok(line)
    }

    #[cfg(not(unix))]
    fn readline(&mut self) -> Result<String> {
        let mut line = String::new();
        std::io::stdin()
            .read_line(&mut line)
            .map_err(|e| AerieError::Config(format!("read the terminal: {e}")))?;
        Ok(line)
    }
}

/// Parses a yes or no answer. An empty answer takes the default.
#[must_use]
pub fn parse_yes_no(text: &str, default_yes: bool) -> Option<bool> {
    match text.trim().to_ascii_lowercase().as_str() {
        "" => Some(default_yes),
        "y" | "yes" => Some(true),
        "n" | "no" => Some(false),
        _ => None,
    }
}

/// Parses a port.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the text is not a port, or is zero.
pub fn parse_port(text: &str) -> Result<u16> {
    let port: u16 = text
        .trim()
        .parse()
        .map_err(|_| AerieError::Config(format!("`{text}` is not a port number")))?;
    if port == 0 {
        return Err(AerieError::Config("the port must not be zero".to_owned()));
    }
    Ok(port)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_answer_takes_the_default() {
        assert_eq!(parse_yes_no("", true), Some(true));
        assert_eq!(parse_yes_no("  ", false), Some(false));
    }

    #[test]
    fn a_typo_answers_nothing() {
        assert_eq!(parse_yes_no("maybe", true), None);
        assert_eq!(parse_yes_no("yes please", true), None);
    }

    #[test]
    fn yes_and_no_are_case_insensitive() {
        assert_eq!(parse_yes_no("Y", false), Some(true));
        assert_eq!(parse_yes_no("No", true), Some(false));
    }

    #[test]
    fn a_port_is_a_number_that_is_not_zero() {
        assert_eq!(parse_port("8787").unwrap(), 8787);
        assert!(parse_port("0").is_err());
        assert!(parse_port("http").is_err());
        assert!(parse_port("70000").is_err());
    }
}
