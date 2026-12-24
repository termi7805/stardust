macro_rules! catalog {
    ($($group:ident {
        $($key:ident $(($($param:ident),+))? =
            $($text:literal)?
            $(match $count:ident { 1 => $one:literal, _ => $other:literal $(,)? })?;
        )+
    })+) => {
        pub(crate) const KEYS: &[&str] = &[$($(
            concat!(stringify!($group), ".", stringify!($key) $($(, " ", stringify!($param))+)?),
        )+)+];
        $(pub mod $group {
            $($crate::catalog::message! {
                $key [$($($param)+)?] $($text)? $($count $one $other)?
            })+
        })+
    };
}

macro_rules! message {
    ($key:ident [] $text:literal) => {
        pub const fn $key() -> &'static str {
            $text
        }
    };
    ($key:ident [$($param:ident)+] $text:literal) => {
        $crate::catalog::message! { $key [$($param)+] format!($text) }
    };
    ($key:ident [$($param:ident)+] $count:ident $one:literal $other:literal) => {
        $crate::catalog::message! {
            $key [$($param)+]
            if $count.to_string() == "1" { format!($one) } else { format!($other) }
        }
    };
    ($key:ident [$($param:ident)+] $($body:tt)+) => {
        #[allow(non_camel_case_types)]
        pub struct $key<'a> {
            $(pub $param: &'a dyn std::fmt::Display,)+
        }

        impl $key<'_> {
            pub fn text(self) -> String {
                let Self { $($param),+ } = self;
                $($body)+
            }
        }
    };
}

pub(crate) use {catalog, message};

pub(crate) const fn assert_same_keys(a: &[&str], b: &[&str]) {
    let mut i = 0;
    while i < a.len() && i < b.len() {
        if !same(a[i].as_bytes(), b[i].as_bytes()) {
            panic!("{}", a[i]);
        }
        i += 1;
    }
    if i < a.len() {
        panic!("{}", a[i]);
    }
    if i < b.len() {
        panic!("{}", b[i]);
    }
}

const fn same(a: &[u8], b: &[u8]) -> bool {
    let mut i = 0;
    while i < a.len() && i < b.len() && a[i] == b[i] {
        i += 1;
    }
    i == a.len() && i == b.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    catalog! {
        changes {
            title = "Cambios";
            files(n) = match n { 1 => "{n} archivo", _ => "{n} archivos" };
            moved(title, n) = match n { 1 => "«{title}»: uno", _ => "«{title}»: {n}" };
            cost(usd) = "{usd:.2} $";
        }
    }

    #[test]
    fn plurals_and_named_parameters() {
        let files = |n: usize| changes::files { n: &n }.text();
        assert_eq!(
            [0, 1, 2, 11].map(files),
            ["0 archivos", "1 archivo", "2 archivos", "11 archivos"]
        );
        assert_eq!(changes::moved { n: &1u64, title: &"a" }.text(), "«a»: uno");
        assert_eq!(changes::cost { usd: &1.239 }.text(), "1.24 $");
        assert_eq!(changes::title(), "Cambios");
        assert_eq!(
            KEYS,
            ["changes.title", "changes.files n", "changes.moved title n", "changes.cost usd"]
        );
    }

    #[test]
    fn catalogs_must_declare_the_same() {
        let differ = |a: &'static [&str], b: &'static [&str]| {
            std::panic::catch_unwind(|| assert_same_keys(a, b)).is_err()
        };
        assert!(!differ(KEYS, KEYS));
        assert!(differ(&["a.b"], &[]) && differ(&[], &["a.b"]));
        assert!(differ(&["a.b n"], &["a.b"]) && differ(&["a.b n"], &["a.b m"]));
    }
}
