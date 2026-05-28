use crate::drivers::chardev::CharDevice;
use crate::drivers::chardev::UART;
use core::fmt::{self, Write};

struct Stdout;

impl Write for Stdout {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        // Write UTF-8 bytes verbatim so multi-byte chars (e.g. CJK) survive.
        // The previous `c as u8` cast truncated each char to a single byte.
        for &b in s.as_bytes() {
            UART.write(b);
        }
        Ok(())
    }
}

pub fn print(args: fmt::Arguments) {
    Stdout.write_fmt(args).unwrap();
}

#[macro_export]
macro_rules! print {
    ($fmt: literal $(, $($arg: tt)+)?) => {
        $crate::console::print(format_args!($fmt $(, $($arg)+)?))
    }
}

#[macro_export]
macro_rules! println {
    ($fmt: literal $(, $($arg: tt)+)?) => {
        $crate::console::print(format_args!(concat!($fmt, "\n") $(, $($arg)+)?))
    }
}

#[macro_export]
macro_rules! errorln {
    ($fmt: literal $(, $($arg: tt)+)?) => {
        $crate::console::print(
            format_args!(
                concat!("\x1b[31m[ERROR] ", $fmt, "\x1b[0m\n")
                $(, $($arg)+)?
            )
        )
    }
}

#[macro_export]
macro_rules! logln {
    ($fmt: literal $(, $($arg: tt)+)?) => {
        $crate::console::print(
            format_args!(
                concat!("\x1b[34m[LOG] ", $fmt, "\x1b[0m\n")
                $(, $($arg)+)?
            )
        )
    }
}
