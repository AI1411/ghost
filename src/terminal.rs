use std::io::{self, Stdout};

use crossterm::{
    cursor::{Hide, Show},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};

pub trait TerminalOps {
    fn enable_raw_mode(&mut self) -> io::Result<()>;
    fn disable_raw_mode(&mut self) -> io::Result<()>;
    fn enter_alternate_screen(&mut self) -> io::Result<()>;
    fn leave_alternate_screen(&mut self) -> io::Result<()>;
    fn hide_cursor(&mut self) -> io::Result<()>;
    fn show_cursor(&mut self) -> io::Result<()>;
}

pub struct CrosstermTerminalOps {
    stdout: Stdout,
}

impl CrosstermTerminalOps {
    pub fn new() -> Self {
        Self {
            stdout: io::stdout(),
        }
    }
}

impl Default for CrosstermTerminalOps {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalOps for CrosstermTerminalOps {
    fn enable_raw_mode(&mut self) -> io::Result<()> {
        enable_raw_mode()
    }

    fn disable_raw_mode(&mut self) -> io::Result<()> {
        disable_raw_mode()
    }

    fn enter_alternate_screen(&mut self) -> io::Result<()> {
        execute!(self.stdout, EnterAlternateScreen)
    }

    fn leave_alternate_screen(&mut self) -> io::Result<()> {
        execute!(self.stdout, LeaveAlternateScreen)
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        execute!(self.stdout, Hide)
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        execute!(self.stdout, Show)
    }
}

pub struct TerminalGuard<T: TerminalOps> {
    ops: T,
    raw_mode: bool,
    alternate_screen: bool,
    cursor_hidden: bool,
}

impl<T: TerminalOps> TerminalGuard<T> {
    pub fn acquire(ops: T) -> io::Result<Self> {
        let mut guard = Self {
            ops,
            raw_mode: false,
            alternate_screen: false,
            cursor_hidden: false,
        };

        guard.ops.enable_raw_mode()?;
        guard.raw_mode = true;
        guard.ops.enter_alternate_screen()?;
        guard.alternate_screen = true;
        guard.ops.hide_cursor()?;
        guard.cursor_hidden = true;

        Ok(guard)
    }

    pub fn restore(&mut self) {
        if self.cursor_hidden {
            self.cursor_hidden = false;
            let _ = self.ops.show_cursor();
        }
        if self.alternate_screen {
            self.alternate_screen = false;
            let _ = self.ops.leave_alternate_screen();
        }
        if self.raw_mode {
            self.raw_mode = false;
            let _ = self.ops.disable_raw_mode();
        }
    }
}

impl<T: TerminalOps> Drop for TerminalGuard<T> {
    fn drop(&mut self) {
        self.restore();
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::RefCell,
        panic::{catch_unwind, AssertUnwindSafe},
        rc::Rc,
    };

    use super::*;

    #[derive(Clone)]
    struct MockOps {
        events: Rc<RefCell<Vec<&'static str>>>,
        fail_at: Option<&'static str>,
    }

    impl MockOps {
        fn new() -> Self {
            Self {
                events: Rc::new(RefCell::new(Vec::new())),
                fail_at: None,
            }
        }

        fn failing(name: &'static str) -> Self {
            Self {
                fail_at: Some(name),
                ..Self::new()
            }
        }

        fn record(&mut self, name: &'static str) -> io::Result<()> {
            self.events.borrow_mut().push(name);
            if self.fail_at == Some(name) {
                Err(io::Error::other("injected failure"))
            } else {
                Ok(())
            }
        }
    }

    impl TerminalOps for MockOps {
        fn enable_raw_mode(&mut self) -> io::Result<()> {
            self.record("enable raw")
        }

        fn disable_raw_mode(&mut self) -> io::Result<()> {
            self.record("disable raw")
        }

        fn enter_alternate_screen(&mut self) -> io::Result<()> {
            self.record("enter alt")
        }

        fn leave_alternate_screen(&mut self) -> io::Result<()> {
            self.record("leave alt")
        }

        fn hide_cursor(&mut self) -> io::Result<()> {
            self.record("hide cursor")
        }

        fn show_cursor(&mut self) -> io::Result<()> {
            self.record("show cursor")
        }
    }

    #[test]
    fn drop_restores_acquired_state_in_reverse_order() {
        let ops = MockOps::new();
        let events = ops.events.clone();

        drop(TerminalGuard::acquire(ops).expect("acquire succeeds"));

        assert_eq!(
            events.borrow().as_slice(),
            [
                "enable raw",
                "enter alt",
                "hide cursor",
                "show cursor",
                "leave alt",
                "disable raw"
            ]
        );
    }

    #[test]
    fn initialization_failure_restores_only_acquired_state_once() {
        let ops = MockOps::failing("enter alt");
        let events = ops.events.clone();

        let error = match TerminalGuard::acquire(ops) {
            Ok(_) => panic!("initialization unexpectedly succeeded"),
            Err(error) => error,
        };

        assert_eq!(error.kind(), io::ErrorKind::Other);
        assert_eq!(
            events.borrow().as_slice(),
            ["enable raw", "enter alt", "disable raw"]
        );
    }

    #[test]
    fn manual_restore_is_not_repeated_on_drop() {
        let ops = MockOps::new();
        let events = ops.events.clone();
        let mut guard = TerminalGuard::acquire(ops).expect("acquire succeeds");

        guard.restore();
        drop(guard);

        assert_eq!(
            events.borrow().as_slice(),
            [
                "enable raw",
                "enter alt",
                "hide cursor",
                "show cursor",
                "leave alt",
                "disable raw"
            ]
        );
    }

    #[test]
    fn panic_unwind_restores_terminal_state() {
        let ops = MockOps::new();
        let events = ops.events.clone();

        let result = catch_unwind(AssertUnwindSafe(|| {
            let _guard = TerminalGuard::acquire(ops).expect("acquire succeeds");
            panic!("intentional panic");
        }));

        assert!(result.is_err());
        assert_eq!(
            events.borrow().as_slice(),
            [
                "enable raw",
                "enter alt",
                "hide cursor",
                "show cursor",
                "leave alt",
                "disable raw"
            ]
        );
    }
}
