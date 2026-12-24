//! Log de un nodo por ventanas: solo se guardan los tramos cercanos a lo que se ve.

use std::{
    collections::{BTreeMap, HashSet},
    ops::Range,
};

use gpui::SharedString;

use crate::{model::NodeKey, text};

/// Líneas por petición.
const CHUNK: u64 = 200;
/// Tramos que se conservan por encima y por debajo de lo visible.
const KEEP: u64 = 3;
const LINE_CHARS: usize = 600;

const _: () = assert!(CHUNK <= stardust_core::protocol::MAX_LOG_LINES as u64);

#[derive(Default)]
pub struct LogStore {
    /// Nodo e intento a los que pertenecen las líneas.
    source: Option<(NodeKey, u32)>,
    total: u64,
    chunks: BTreeMap<u64, Vec<SharedString>>,
    in_flight: HashSet<u64>,
    /// Tramo que el daemon devolvió vacío y el total de entonces: no se repite hasta que crezca.
    stalled: Option<(u64, u64)>,
    pub error: Option<String>,
}

impl LogStore {
    /// Apunta a un nodo. Devuelve si cambia algo visible.
    pub fn follow(&mut self, source: Option<(NodeKey, u32)>, total: u64) -> bool {
        if self.source != source {
            *self = Self { source, total, ..Self::default() };
            return true;
        }
        let grew = total > self.total;
        self.total = self.total.max(total);
        grew
    }

    pub fn source(&self) -> Option<&(NodeKey, u32)> {
        self.source.as_ref()
    }

    pub fn total(&self) -> u64 {
        self.total
    }

    /// `None` si esa línea aún no ha llegado.
    pub fn line(&self, ix: u64) -> Option<&SharedString> {
        self.chunks.get(&(ix / CHUNK))?.get((ix % CHUNK) as usize)
    }

    /// La línea más larga de las cargadas: fija el ancho desplazable.
    pub fn widest(&self) -> Option<u64> {
        let lines = self.chunks.iter().flat_map(|(chunk, lines)| {
            lines.iter().enumerate().map(move |(i, l)| (l.len(), chunk * CHUNK + i as u64))
        });
        lines.max().map(|(_, ix)| ix)
    }

    /// Descarta lo lejano a `visible` y devuelve las peticiones que faltan (inicio y cuenta).
    pub fn want(&mut self, visible: Range<u64>) -> Vec<(u64, u32)> {
        if self.error.is_some() || visible.is_empty() {
            return vec![];
        }
        let (first, last) = (visible.start / CHUNK, (visible.end - 1) / CHUNK);
        self.chunks.retain(|&c, _| c + KEEP >= first && c <= last + KEEP);
        let mut requests = vec![];
        for chunk in first..=last {
            let have = self.chunks.get(&chunk).map_or(0, |c| c.len() as u64);
            let start = chunk * CHUNK + have;
            let end = ((chunk + 1) * CHUNK).min(self.total);
            if start >= end || self.stalled == Some((chunk, self.total)) {
                continue;
            }
            if self.in_flight.insert(chunk) {
                requests.push((start, (end - start) as u32));
            }
        }
        requests
    }

    /// Guarda una respuesta. `source` es el de la petición: si ya se mira otra cosa, se ignora.
    pub fn receive(
        &mut self,
        source: &(NodeKey, u32),
        asked: u64,
        reply: Result<(u64, u64, Vec<String>), String>,
    ) -> bool {
        if self.source.as_ref() != Some(source) {
            return false;
        }
        let chunk = asked / CHUNK;
        self.in_flight.remove(&chunk);
        let (start, total, lines) = match reply {
            Ok(reply) => reply,
            Err(e) => {
                self.error = Some(e);
                return true;
            }
        };
        self.total = self.total.max(total);
        let have = self.chunks.get(&chunk).map_or(0, |c| c.len() as u64);
        if lines.is_empty() || start != chunk * CHUNK + have {
            self.stalled = Some((chunk, self.total));
            return true;
        }
        let room = (CHUNK - have) as usize;
        self.chunks
            .entry(chunk)
            .or_default()
            .extend(lines.iter().take(room).map(|l| text::clean(l, LINE_CHARS).into()));
        true
    }

    /// Tras reconectar no llegarán las respuestas pendientes.
    pub fn disconnected(&mut self) {
        self.in_flight.clear();
        self.stalled = None;
        self.error = None;
    }

    #[cfg(test)]
    fn loaded(&self) -> usize {
        self.chunks.values().map(Vec::len).sum()
    }
}

#[cfg(test)]
mod tests {
    use stardust_core::WorkflowId;

    use super::*;

    fn source(attempt: u32) -> (NodeKey, u32) {
        ((WorkflowId(1), "work".try_into().unwrap()), attempt)
    }

    fn lines(start: u64, count: u32) -> Vec<String> {
        (start..start + count as u64).map(|i| format!("línea {i}")).collect()
    }

    fn serve(log: &mut LogStore, visible: Range<u64>) -> usize {
        let requests = log.want(visible);
        for &(start, count) in &requests {
            let total = log.total();
            log.receive(&source(1), start, Ok((start, total, lines(start, count))));
        }
        requests.len()
    }

    #[test]
    fn loads_only_what_is_near_the_view() {
        let mut log = LogStore::default();
        log.follow(Some(source(1)), 1_000_000);
        for start in (0..1_000_000).step_by(100_000) {
            assert!(serve(&mut log, start..start + 40) > 0);
            assert_eq!(serve(&mut log, start..start + 40), 0, "no repite lo que ya tiene");
            assert_eq!(log.line(start + 7).unwrap().as_ref(), format!("línea {}", start + 7));
            assert!(log.loaded() <= (2 * KEEP as usize + 2) * CHUNK as usize);
        }
        assert!(log.line(0).is_none(), "lo lejano se descarta");
    }

    #[test]
    fn tail_grows_without_asking_twice() {
        let mut log = LogStore::default();
        log.follow(Some(source(1)), 10);
        assert_eq!(log.want(0..10), [(0, 10)]);
        assert_eq!(log.want(0..10), [], "ya está pedida");
        log.receive(&source(1), 0, Ok((0, 10, lines(0, 10))));
        assert!(log.follow(Some(source(1)), 15));
        assert_eq!(log.want(0..15), [(10, 5)]);
        // El daemon puede recortar la respuesta: se pide el resto.
        log.receive(&source(1), 10, Ok((10, 15, lines(10, 2))));
        assert_eq!(log.want(0..15), [(12, 3)]);
        log.receive(&source(1), 12, Ok((12, 15, vec![])));
        assert_eq!(log.want(0..15), [], "una respuesta vacía no entra en bucle");
        log.follow(Some(source(1)), 16);
        assert_eq!(log.want(0..16), [(12, 4)]);
    }

    #[test]
    fn a_new_attempt_drops_late_replies() {
        let mut log = LogStore::default();
        log.follow(Some(source(1)), 10);
        log.want(0..10);
        log.follow(Some(source(2)), 3);
        assert!(!log.receive(&source(1), 0, Ok((0, 10, lines(0, 10)))));
        assert_eq!((log.total(), log.loaded()), (3, 0));
        assert_eq!(log.want(0..3), [(0, 3)]);
    }

    #[test]
    fn hostile_lines_are_neutralized() {
        let mut log = LogStore::default();
        log.follow(Some(source(1)), 1);
        log.receive(&source(1), 0, Ok((0, 1, vec![format!("\u{1b}[31m{}", "x".repeat(9999))])));
        let line = log.line(0).unwrap();
        assert!(line.starts_with('x') && line.chars().count() < LINE_CHARS + 20);
    }
}
