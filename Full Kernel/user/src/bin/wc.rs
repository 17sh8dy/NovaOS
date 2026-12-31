//! `wc`: counts lines, words and bytes (see `nova_sh::tools`, where all the tools are).

#![no_std]
#![no_main]

fn main() -> i64 {
    nova_user::tool::main("wc")
}

nova_user::entry!(main);
