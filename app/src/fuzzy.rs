//! Filtrado difuso de la paleta.

/// Puntúa `text` si contiene las letras de `query` en orden, sin distinguir mayúsculas ni
/// tildes. Premia los inicios de palabra y las letras seguidas.
pub fn score(query: &str, text: &str) -> Option<i32> {
    let text: Vec<char> = text.chars().map(fold).collect();
    let query: Vec<char> = query.chars().filter(|c| !c.is_whitespace()).map(fold).collect();
    let Some(&first) = query.first() else { return Some(0) };
    // La primera aparición no siempre es la mejor («wf» en «new workflow»): se prueban todas.
    (0..text.len()).filter(|&i| text[i] == first).filter_map(|i| score_from(&query, &text, i)).max()
}

fn score_from(query: &[char], text: &[char], start: usize) -> Option<i32> {
    let mut score = 0;
    let mut previous: Option<usize> = None;
    let mut from = start;
    for &q in query {
        let i = from + text[from..].iter().position(|&t| t == q)?;
        score += 1;
        if i == 0 || !text[i - 1].is_alphanumeric() {
            score += 6;
        }
        match previous {
            Some(p) if p + 1 == i => score += 8,
            Some(p) => score -= (i - p).min(5) as i32,
            None => score -= i.min(10) as i32 / 4,
        }
        previous = Some(i);
        from = i + 1;
    }
    Some(score)
}

fn fold(c: char) -> char {
    match c.to_lowercase().next().unwrap_or(c) {
        'á' => 'a',
        'é' => 'e',
        'í' => 'i',
        'ó' => 'o',
        'ú' | 'ü' => 'u',
        'ñ' => 'n',
        c => c,
    }
}

/// Índices de los elementos que coinciden, del mejor al peor; a igualdad, en su orden original.
pub fn filter<'a>(query: &str, items: impl IntoIterator<Item = &'a str>) -> Vec<usize> {
    let mut hits: Vec<(i32, usize)> =
        items.into_iter().enumerate().filter_map(|(i, t)| Some((score(query, t)?, i))).collect();
    hits.sort_by_key(|&(score, i)| (-score, i));
    hits.into_iter().map(|(_, i)| i).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ITEMS: [&str; 5] = [
        "Ver Matrix",
        "Nuevo workflow",
        "WF-01 · OAuth Device Flow",
        "WF-02 · Webhook",
        "Pausar ejecución",
    ];

    #[test]
    fn empty_query_keeps_order() {
        assert_eq!(filter("", ITEMS), [0, 1, 2, 3, 4]);
    }

    #[test]
    fn matches_subsequences_ignoring_case_and_accents() {
        assert_eq!(filter("oadf", ITEMS), [2]);
        assert_eq!(filter("EJECUCION", ITEMS), [4]);
        assert_eq!(filter("zzz", ITEMS), [0; 0]);
    }

    #[test]
    fn word_starts_and_runs_win() {
        assert_eq!(filter("wf02", ITEMS)[0], 3);
        assert_eq!(filter("work", ITEMS)[0], 1);
        assert_eq!(filter("wf", ITEMS)[..2], [2, 3]);
    }
}
