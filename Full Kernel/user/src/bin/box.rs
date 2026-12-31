//! `box NAME ...`: all the small tools (`head`, `sort`, `find`, ...) in one program. The shell adds the `box`.

#![no_std]
#![no_main]

fn main() -> i64 {
    nova_user::tool::any()
}

nova_user::entry!(main);
