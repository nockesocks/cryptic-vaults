//! A client for QEMU's monitor (QMP) on its unix socket: the way a plugged-in USB stick reaches the VM.

use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use serde_json::{json, Value};

use crate::config;

/// One open connection: raw bytes out, one line of JSON in.
pub trait QmpLink: Send {
    fn send(&mut self, data: &[u8]) -> io::Result<()>;
    /// The next line, or `None` when QEMU closed the connection.
    fn read_line(&mut self) -> io::Result<Option<String>>;
}

pub trait QmpConnector: Send + Sync {
    fn connect(&self) -> io::Result<Box<dyn QmpLink>>;
}

#[derive(Debug)]
pub enum QmpError {
    Io(io::Error),
    /// QEMU hung up.
    Closed,
    /// An answer that is not JSON, or lacks what a reply must have.
    Protocol(String),
    /// QEMU refused the command.
    Command {
        name: String,
        desc: String,
    },
}

impl QmpError {
    /// Closed connections and refused commands: the ones a clean-up swallows. Socket errors and garbage are not.
    pub fn is_runtime(&self) -> bool {
        matches!(self, QmpError::Closed | QmpError::Command { .. })
    }
}

impl fmt::Display for QmpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            QmpError::Io(e) => write!(f, "QEMU monitor: {e}"),
            QmpError::Closed => f.write_str("QEMU closed the monitor connection"),
            QmpError::Protocol(what) => write!(f, "QEMU monitor: {what}"),
            QmpError::Command { name, desc } => write!(f, "{name}: {desc}"),
        }
    }
}

impl std::error::Error for QmpError {}

impl From<io::Error> for QmpError {
    fn from(e: io::Error) -> Self {
        QmpError::Io(e)
    }
}

pub struct Qmp {
    link: Box<dyn QmpLink>,
}

impl Qmp {
    /// Connects, reads the greeting and switches the monitor to command mode.
    pub fn open(connector: &dyn QmpConnector) -> Result<Qmp, QmpError> {
        let mut qmp = Qmp {
            link: connector.connect()?,
        };
        qmp.reply()?; // the greeting
        qmp.cmd("qmp_capabilities", json!({}))?;
        Ok(qmp)
    }

    /// The next answer; events (messages with an `event` key) are skipped.
    fn reply(&mut self) -> Result<Value, QmpError> {
        loop {
            let line = self.link.read_line()?.ok_or(QmpError::Closed)?;
            let msg: Value = serde_json::from_str(&line)
                .map_err(|e| QmpError::Protocol(format!("answer is not JSON ({e})")))?;
            if msg.get("event").is_none() {
                return Ok(msg);
            }
        }
    }

    /// Runs one command; the answer's `return` value, or the refusal as `QmpError::Command`.
    pub fn cmd(&mut self, name: &str, args: Value) -> Result<Value, QmpError> {
        let request = json!({"execute": name, "arguments": args});
        self.link.send(request.to_string().as_bytes())?;
        let mut answer = self.reply()?;
        if let Some(error) = answer.get("error") {
            let desc = error
                .get("desc")
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            return Err(QmpError::Command {
                name: name.to_string(),
                desc: desc.to_string(),
            });
        }
        match answer.get_mut("return") {
            Some(value) => Ok(value.take()),
            None => Err(QmpError::Protocol(format!("{name}: answer has no return"))),
        }
    }
}

/// The real socket. Reads and writes time out, so a stuck QEMU cannot hang the bridge.
pub struct SocketConnector {
    pub path: PathBuf,
}

struct SocketLink {
    reader: BufReader<UnixStream>,
}

impl QmpConnector for SocketConnector {
    fn connect(&self) -> io::Result<Box<dyn QmpLink>> {
        let stream = UnixStream::connect(&self.path)?;
        stream.set_read_timeout(Some(config::QMP_TIMEOUT))?;
        stream.set_write_timeout(Some(config::QMP_TIMEOUT))?;
        Ok(Box::new(SocketLink {
            reader: BufReader::new(stream),
        }))
    }
}

impl QmpLink for SocketLink {
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        let stream = self.reader.get_mut();
        stream.write_all(data)?;
        stream.flush()
    }

    fn read_line(&mut self) -> io::Result<Option<String>> {
        let mut line = String::new();
        let read = (&mut self.reader)
            .take(config::QMP_MAX_LINE_BYTES)
            .read_line(&mut line)?;
        Ok((read > 0).then_some(line))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::FakeQmp;

    mod open {
        use super::*;

        #[test]
        fn reads_the_greeting_then_sends_capabilities() {
            // Arrange
            let fake = FakeQmp::new();
            // Act
            let qmp = Qmp::open(&fake);
            // Assert
            assert!(qmp.is_ok());
            assert_eq!(fake.commands(), ["qmp_capabilities"]);
        }

        #[test]
        fn refused_connection_is_an_io_error() {
            // Arrange
            let fake = FakeQmp::new().refusing(io::ErrorKind::ConnectionRefused);
            // Act
            let r = Qmp::open(&fake);
            // Assert
            assert!(
                matches!(r, Err(QmpError::Io(e)) if e.kind() == io::ErrorKind::ConnectionRefused)
            );
        }

        #[test]
        fn hangup_during_the_greeting_is_closed() {
            // Arrange
            let fake = FakeQmp::new().hanging_up_at_start();
            // Act
            let r = Qmp::open(&fake);
            // Assert
            assert!(matches!(r, Err(QmpError::Closed)));
        }
    }

    mod cmd {
        use super::*;

        #[test]
        fn sends_execute_and_arguments_and_returns_the_value() {
            // Arrange
            let fake = FakeQmp::new().replying("query-block", json!([{"qdev": "x"}]));
            let mut qmp = fake.open();
            // Act
            let r = qmp.cmd("query-block", json!({}));
            // Assert
            assert_eq!(r.ok(), Some(json!([{"qdev": "x"}])));
            assert_eq!(
                fake.requests().last().cloned(),
                Some(json!({"execute": "query-block", "arguments": {}}))
            );
        }

        #[test]
        fn events_before_the_answer_are_skipped() {
            // Arrange
            let fake = FakeQmp::new().with_events_before_answers();
            let mut qmp = fake.open();
            // Act
            let r = qmp.cmd("device_del", json!({"id": "c_disk4"}));
            // Assert
            assert_eq!(r.ok(), Some(json!({})));
        }

        #[test]
        fn error_answer_becomes_a_command_error_with_the_description() {
            // Arrange
            let fake = FakeQmp::new().failing("device_add", "Bus 'scsi0.0' not found");
            let mut qmp = fake.open();
            // Act
            let r = qmp.cmd("device_add", json!({}));
            // Assert
            let e = r.err().map(|e| e.to_string());
            assert_eq!(e.as_deref(), Some("device_add: Bus 'scsi0.0' not found"));
        }

        #[test]
        fn closed_connection_is_closed() {
            // Arrange
            let fake = FakeQmp::new().closing_at("blockdev-add");
            let mut qmp = fake.open();
            // Act
            let r = qmp.cmd("blockdev-add", json!({}));
            // Assert
            assert!(matches!(r, Err(QmpError::Closed)));
            assert_eq!(
                r.err().map(|e| e.to_string()).as_deref(),
                Some("QEMU closed the monitor connection")
            );
        }

        #[test]
        fn answer_that_is_not_json_is_a_protocol_error() {
            // Arrange
            let fake = FakeQmp::new().garbage_at("query-block");
            let mut qmp = fake.open();
            // Act
            let r = qmp.cmd("query-block", json!({}));
            // Assert
            assert!(matches!(r, Err(QmpError::Protocol(_))));
        }

        #[test]
        fn answer_without_return_or_error_is_a_protocol_error() {
            // Arrange
            let fake = FakeQmp::new().raw_answer("query-block", "{}");
            let mut qmp = fake.open();
            // Act
            let r = qmp.cmd("query-block", json!({}));
            // Assert
            assert!(matches!(r, Err(QmpError::Protocol(_))));
        }

        #[test]
        fn error_without_description_still_names_the_command() {
            // Arrange
            let fake = FakeQmp::new().raw_answer("x", r#"{"error": {}}"#);
            let mut qmp = fake.open();
            // Act
            let r = qmp.cmd("x", json!({}));
            // Assert
            assert_eq!(
                r.err().map(|e| e.to_string()).as_deref(),
                Some("x: unknown error")
            );
        }
    }

    mod is_runtime {
        use super::*;

        #[test]
        fn closed_and_command_are_runtime_the_rest_are_not() {
            // Arrange / Act / Assert
            assert!(QmpError::Closed.is_runtime());
            assert!(QmpError::Command {
                name: "a".into(),
                desc: "b".into()
            }
            .is_runtime());
            assert!(!QmpError::Protocol("x".into()).is_runtime());
            assert!(!QmpError::Io(io::Error::other("x")).is_runtime());
        }
    }
}
