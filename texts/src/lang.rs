use std::sync::{
    LazyLock,
    atomic::{AtomicU8, Ordering},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Es,
    En,
}

static CURRENT: LazyLock<AtomicU8> = LazyLock::new(|| AtomicU8::new(Lang::system() as u8));

pub fn lang() -> Lang {
    if CURRENT.load(Ordering::Relaxed) == Lang::Es as u8 { Lang::Es } else { Lang::En }
}

pub fn set_lang(lang: Lang) {
    CURRENT.store(lang as u8, Ordering::Relaxed);
}

impl Lang {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Es => "es",
            Self::En => "en",
        }
    }

    pub fn system() -> Self {
        Self::detect(|name| std::env::var(name).ok())
    }

    fn detect(var: impl Fn(&str) -> Option<String>) -> Self {
        let locale = ["STARDUST_LANG", "LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .find_map(|name| var(name).filter(|v| !v.is_empty()))
            .unwrap_or_default();
        let language = locale.split(['_', '-', '.', '@']).next().unwrap_or_default();
        if language.eq_ignore_ascii_case("es") { Self::Es } else { Self::En }
    }
}

#[cfg(test)]
pub(crate) static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use crate::t;

    #[test]
    fn the_first_locale_variable_with_a_value_decides() {
        let detect = |vars: &[(&str, &str)]| {
            Lang::detect(|name| {
                vars.iter().find(|(n, _)| *n == name).map(|(_, value)| (*value).to_owned())
            })
        };
        for es in ["es", "es_ES.UTF-8", "es_MX", "es-AR", "es.UTF-8", "es@euro"] {
            assert_eq!(detect(&[("LANG", es)]), Lang::Es, "{es}");
        }
        for en in ["en_US.UTF-8", "fr_FR.UTF-8", "C", "POSIX", "C.UTF-8", "est_EE", ""] {
            assert_eq!(detect(&[("LANG", en)]), Lang::En, "{en}");
        }
        assert_eq!(detect(&[]), Lang::En);
        assert_eq!(detect(&[("LC_ALL", ""), ("LC_MESSAGES", "es_ES"), ("LANG", "en")]), Lang::Es);
        assert_eq!(detect(&[("LC_ALL", "en_US"), ("LC_MESSAGES", "es_ES")]), Lang::En);
        assert_eq!(detect(&[("STARDUST_LANG", "es"), ("LC_ALL", "en_US")]), Lang::Es);
    }

    #[test]
    fn the_language_changes_while_running() {
        let _turn = TURN.lock();
        set_lang(Lang::Es);
        assert_eq!((lang(), t!(phase.running)), (Lang::Es, "En marcha"));
        assert_eq!(t!(cli_list.delivered, what = "abc"), "entregado: abc");
        set_lang(Lang::En);
        assert_eq!((lang(), t!(phase.running)), (Lang::En, "Running"));
        assert_eq!(t!(cli_list.delivered, what = "abc"), "delivered: abc");
    }
}
