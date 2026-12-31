//! What Vexa makes of a web page: addresses ([`url`]), the page as a tree ([`html`]), the part of CSS that
//! decides what is visible and what it looks like ([`css`]), and where everything goes ([`layout`]).
//!
//! There are no scripts: a page is a document, and nothing in it can run. Everything here works on text
//! nobody has checked, inside the kernel, so nothing recurses (stacks there are small), every list has a
//! limit, and all arithmetic is on integers.

#![no_std]

extern crate alloc;

#[cfg(test)]
extern crate std;

pub mod css;
pub mod html;
pub mod layout;
pub mod url;

#[cfg(test)]
mod tests;
