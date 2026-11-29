//! Tradução mínima, no mesmo molde do Nexus: o `msgid` é o texto em inglês e a
//! tradução pt-BR vem de uma tabela gerada por `tools/gen_i18n.py` a partir de
//! `po/pt_BR.json` (que reaproveita o catálogo do Nexus). Msgid sem tradução
//! cai no próprio inglês, nunca em texto vazio.
//!
//! Formatos seguem o `%s`/`%d` do Python, na ordem, como no Nexus, para a
//! mesma frase servir nos dois aplicativos.

use std::fmt::Display;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    En = 0,
    Pt = 1,
}

// Nos testes o idioma fica em inglês: os testes conferem as mensagens e não
// podem depender do locale de quem os roda.
static LANG: AtomicU8 = AtomicU8::new(0);

/// Idioma pedido pelo ambiente. A ordem é a do gettext/Python (a que o Nexus usa):
/// `LANGUAGE`, `LC_ALL`, `LC_MESSAGES`, `LANG`; o primeiro que estiver preenchido decide.
/// `C`/`POSIX` significa "sem tradução" e vale mesmo que `LANG` peça português.
pub fn detect() -> Lang {
    detect_from(|name| std::env::var(name).ok())
}

pub fn detect_from(get: impl Fn(&str) -> Option<String>) -> Lang {
    for var in ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"] {
        let Some(value) = get(var) else { continue };
        // LANGUAGE é uma lista separada por ":"; o primeiro item é o preferido.
        let first = value.split(':').next().unwrap_or("").trim().to_lowercase();
        if first.is_empty() {
            continue;
        }
        if first == "c" || first == "posix" || first.starts_with("c.") {
            return Lang::En;
        }
        return if first.starts_with("pt") { Lang::Pt } else { Lang::En };
    }
    Lang::En
}

pub fn set(lang: Lang) {
    LANG.store(lang as u8, Ordering::SeqCst);
}

pub fn current() -> Lang {
    if LANG.load(Ordering::SeqCst) == 1 { Lang::Pt } else { Lang::En }
}

/// Traduz um msgid.
pub fn tr(msgid: &str) -> String {
    if current() == Lang::Pt {
        let table = crate::i18n_pt::TABLE;
        if let Ok(index) = table.binary_search_by_key(&msgid, |(id, _)| *id) {
            let text = table[index].1;
            if !text.is_empty() {
                return text.to_owned();
            }
        }
    }
    msgid.to_owned()
}

/// Traduz e preenche os `%s`/`%d`, em ordem. `%%` vira `%`.
pub fn trf(msgid: &str, args: &[&dyn Display]) -> String {
    let rendered: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    fill(&tr(msgid), &rendered)
}

pub fn fill(template: &str, args: &[String]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut next = 0usize;
    let mut chars = template.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        match chars.peek() {
            Some('s') | Some('d') => {
                chars.next();
                if let Some(arg) = args.get(next) {
                    out.push_str(arg);
                    next += 1;
                } else {
                    out.push_str("%s");
                }
            }
            Some('%') => {
                chars.next();
                out.push('%');
            }
            _ => out.push('%'),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preenche_em_ordem() {
        assert_eq!(fill("%s: %d de %s", &["a".into(), "3".into(), "b".into()]), "a: 3 de b");
        assert_eq!(fill("100%% de %s", &["x".into()]), "100% de x");
        assert_eq!(fill("sem args %s", &[]), "sem args %s");
        assert_eq!(fill("50% sozinho", &[]), "50% sozinho");
    }

    #[test]
    fn msgid_sem_traducao_volta_igual() {
        let id = String::from("isto não existe no catálogo");
        assert_eq!(tr(&id), id);
    }

    #[test]
    fn tabela_esta_ordenada_para_a_busca_binaria() {
        let table = crate::i18n_pt::TABLE;
        assert!(table.windows(2).all(|w| w[0].0 < w[1].0), "gere de novo com tools/gen_i18n.py");
    }

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |name| pairs.iter().find(|(k, _)| *k == name).map(|(_, v)| (*v).to_owned())
    }

    #[test]
    fn deteccao_do_idioma_pelo_ambiente() {
        assert_eq!(detect_from(env(&[("LANG", "pt_BR.UTF-8")])), Lang::Pt);
        assert_eq!(detect_from(env(&[("LANG", "en_US.UTF-8")])), Lang::En);
        assert_eq!(detect_from(env(&[])), Lang::En);
        // LANGUAGE manda, e só o primeiro item da lista.
        assert_eq!(detect_from(env(&[("LANGUAGE", "pt_BR:en"), ("LANG", "en_US.UTF-8")])), Lang::Pt);
        assert_eq!(detect_from(env(&[("LANGUAGE", "en:pt_BR"), ("LANG", "pt_BR.UTF-8")])), Lang::En);
        // Variável vazia é ignorada.
        assert_eq!(detect_from(env(&[("LC_ALL", ""), ("LANG", "pt_BR.UTF-8")])), Lang::Pt);
        assert_eq!(detect_from(env(&[("LC_ALL", "pt_BR.UTF-8"), ("LANG", "en_US.UTF-8")])), Lang::Pt);
    }

    #[test]
    fn locale_c_forca_ingles_mesmo_com_lang_em_portugues() {
        assert_eq!(detect_from(env(&[("LC_ALL", "C"), ("LANG", "pt_BR.UTF-8")])), Lang::En);
        assert_eq!(detect_from(env(&[("LC_ALL", "POSIX"), ("LANG", "pt_BR.UTF-8")])), Lang::En);
        assert_eq!(detect_from(env(&[("LC_ALL", "C.UTF-8"), ("LANG", "pt_BR.UTF-8")])), Lang::En);
    }
}
