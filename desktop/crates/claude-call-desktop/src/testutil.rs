//! Test-Fixture: eigener Session-Bus mit `dbus-daemon`.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

pub struct TestBus {
    child: Child,
    pub address: String,
}

impl TestBus {
    /// `None`, wenn kein `dbus-daemon` im PATH liegt (der Test meldet das und überspringt sich).
    pub fn start() -> Option<TestBus> {
        let mut child = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .spawn()
            .ok()?;
        let mut line = String::new();
        BufReader::new(child.stdout.take()?)
            .read_line(&mut line)
            .ok()?;
        let address = line.trim().to_string();
        if address.is_empty() {
            let _ = child.kill();
            return None;
        }
        Some(TestBus { child, address })
    }
}

impl Drop for TestBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Startet einen Test-Bus oder meldet das Überspringen deutlich.
#[macro_export]
macro_rules! test_bus_or_skip {
    () => {
        match $crate::testutil::TestBus::start() {
            Some(bus) => bus,
            None => {
                eprintln!("SKIPPED: dbus-daemon not found ({})", module_path!());
                if std::env::var("CLAUDE_CALL_REQUIRE_DBUS").as_deref() == Ok("1") {
                    panic!("CLAUDE_CALL_REQUIRE_DBUS=1, aber dbus-daemon fehlt");
                }
                return;
            }
        }
    };
}
