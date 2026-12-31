#![deny(unused_variables)]

mod catalog;
pub mod en;
pub mod es;
mod lang;
mod problem;

pub use lang::{Lang, lang, set_lang};
pub use problem::{denied, failure, notice, permission_mode};

const _: () = catalog::assert_same_keys(es::KEYS, en::KEYS);

#[macro_export]
macro_rules! t {
    ($group:ident.$key:ident) => {
        match $crate::lang() {
            $crate::Lang::Es => $crate::es::$group::$key(),
            $crate::Lang::En => $crate::en::$group::$key(),
        }
    };
    ($group:ident.$key:ident, $($param:ident = $value:expr),+ $(,)?) => {
        match $crate::lang() {
            $crate::Lang::Es => $crate::es::$group::$key { $($param: &$value),+ }.text(),
            $crate::Lang::En => $crate::en::$group::$key { $($param: &$value),+ }.text(),
        }
    };
}
