//! Transferências em andamento (para o app mostrar progresso) e limite de velocidade.
//!
//! O progresso é só o que foi medido: bytes confirmados pelo provedor (envio) ou gravados no
//! cache (download). A velocidade sai de uma janela de alguns segundos e fica vazia até haver
//! medida suficiente — o app nunca mostra estimativa inventada.

use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Upload,
    Download,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TransferView {
    pub id: u64,
    pub item_id: String,
    pub name: String,
    pub direction: Direction,
    pub done: u64,
    pub total: u64,
    /// Bytes por segundo medidos nos últimos segundos; `None` enquanto não há medida.
    pub bps: Option<u64>,
}

struct Entry {
    item_id: String,
    name: String,
    direction: Direction,
    total: u64,
    done: u64,
    samples: VecDeque<(Instant, u64)>,
}

/// Janela da medida de velocidade.
const WINDOW: Duration = Duration::from_secs(5);
/// Tempo mínimo de amostra para publicar uma velocidade.
const MIN_SPAN: Duration = Duration::from_millis(800);

#[derive(Default)]
pub struct Transfers {
    next: AtomicU64,
    map: Mutex<HashMap<u64, Entry>>,
}

impl Transfers {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Registra uma transferência; ela some da lista quando a guarda é solta.
    pub fn start(
        self: &Arc<Self>,
        item_id: &str,
        name: &str,
        direction: Direction,
        total: u64,
        done: u64,
    ) -> TransferGuard {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let mut samples = VecDeque::new();
        samples.push_back((Instant::now(), done));
        self.lock().insert(
            id,
            Entry {
                item_id: item_id.to_owned(),
                name: name.to_owned(),
                direction,
                total,
                done: done.min(total),
                samples,
            },
        );
        TransferGuard {
            owner: self.clone(),
            id,
        }
    }

    pub fn snapshot(&self) -> Vec<TransferView> {
        self.snapshot_at(Instant::now())
    }

    fn snapshot_at(&self, now: Instant) -> Vec<TransferView> {
        let g = self.lock();
        let mut v: Vec<TransferView> = g
            .iter()
            .map(|(id, e)| TransferView {
                id: *id,
                item_id: e.item_id.clone(),
                name: e.name.clone(),
                direction: e.direction,
                done: e.done,
                total: e.total,
                bps: speed(&e.samples, now),
            })
            .collect();
        v.sort_by_key(|t| t.id);
        v
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Entry>> {
        self.map.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn set(&self, id: u64, done: u64, at: Instant) {
        if let Some(e) = self.lock().get_mut(&id) {
            e.done = done.min(e.total);
            e.samples.push_back((at, e.done));
            while e
                .samples
                .front()
                .is_some_and(|(t, _)| at.duration_since(*t) > WINDOW)
                && e.samples.len() > 2
            {
                e.samples.pop_front();
            }
        }
    }
}

fn speed(samples: &VecDeque<(Instant, u64)>, now: Instant) -> Option<u64> {
    let (t0, b0) = *samples.front()?;
    let (t1, b1) = *samples.back()?;
    // Parado há mais que a janela: sem medida atual.
    if now.duration_since(t1) > WINDOW {
        return None;
    }
    let span = t1.duration_since(t0);
    if span < MIN_SPAN || b1 < b0 {
        return None;
    }
    Some(((b1 - b0) as f64 / span.as_secs_f64()) as u64)
}

pub struct TransferGuard {
    owner: Arc<Transfers>,
    id: u64,
}

impl TransferGuard {
    /// Total de bytes feitos até agora (não incremento).
    pub fn set_done(&self, done: u64) {
        self.owner.set(self.id, done, Instant::now());
    }
}

impl Drop for TransferGuard {
    fn drop(&mut self) {
        self.owner.lock().remove(&self.id);
    }
}

/// Limite de velocidade ajustável com o serviço rodando (0 = sem limite).
pub struct RateLimiter {
    bps: AtomicU64,
    state: Mutex<(Instant, u64)>,
}

impl RateLimiter {
    pub fn new(kbps: u64) -> Arc<Self> {
        Arc::new(Self {
            bps: AtomicU64::new(kbps.saturating_mul(1024)),
            state: Mutex::new((Instant::now(), 0)),
        })
    }

    pub fn set_kbps(&self, kbps: u64) {
        self.bps.store(kbps.saturating_mul(1024), Ordering::Relaxed);
        *self.state.lock().unwrap_or_else(|p| p.into_inner()) = (Instant::now(), 0);
    }

    pub fn kbps(&self) -> u64 {
        self.bps.load(Ordering::Relaxed) / 1024
    }

    /// Quanto esperar antes de mandar/receber mais `n` bytes (e registra o consumo).
    fn reserve(&self, n: u64) -> Duration {
        let bps = self.bps.load(Ordering::Relaxed);
        if bps == 0 {
            return Duration::ZERO;
        }
        let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if g.0.elapsed() > Duration::from_secs(10) {
            *g = (Instant::now(), 0);
        }
        g.1 += n;
        let due = Duration::from_secs_f64(g.1 as f64 / bps as f64);
        due.saturating_sub(g.0.elapsed())
    }

    pub fn take(&self, n: u64) {
        let wait = self.reserve(n);
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
    }
}

/// Estado de transferência compartilhado pelo serviço, motor de envio e cache.
pub struct Io {
    pub transfers: Arc<Transfers>,
    pub upload: Arc<RateLimiter>,
    pub download: Arc<RateLimiter>,
}

impl Io {
    pub fn new(upload_kbps: u64, download_kbps: u64) -> Arc<Self> {
        Arc::new(Self {
            transfers: Transfers::new(),
            upload: RateLimiter::new(upload_kbps),
            download: RateLimiter::new(download_kbps),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_removes_and_progress_is_clamped() {
        let t = Transfers::new();
        {
            let g = t.start("a", "x.bin", Direction::Upload, 100, 0);
            g.set_done(250);
            let s = t.snapshot();
            assert_eq!(s.len(), 1);
            assert_eq!(s[0].done, 100);
        }
        assert!(t.snapshot().is_empty());
    }

    #[test]
    fn speed_needs_real_samples() {
        let t = Transfers::new();
        let g = t.start("a", "x", Direction::Download, 10_000_000, 0);
        // logo no início não há medida
        assert_eq!(t.snapshot()[0].bps, None);
        let base = Instant::now();
        t.set(g.id, 1_000_000, base + Duration::from_millis(500));
        t.set(g.id, 3_000_000, base + Duration::from_millis(1500));
        let s = t.snapshot_at(base + Duration::from_millis(1600));
        let bps = s[0].bps.expect("medida");
        // ~3 MB em ~1,5 s (a primeira amostra é a do início)
        assert!((1_500_000..=2_500_000).contains(&bps), "{bps}");
        // parada há mais que a janela: sem velocidade
        assert_eq!(t.snapshot_at(base + Duration::from_secs(20))[0].bps, None);
    }

    #[test]
    fn limiter_reserves_proportionally_and_can_be_changed() {
        let l = RateLimiter::new(0);
        assert_eq!(l.reserve(10_000_000), Duration::ZERO);
        l.set_kbps(1024); // 1 MiB/s
        let w = l.reserve(2 * 1024 * 1024);
        assert!(
            w > Duration::from_millis(1800) && w <= Duration::from_secs(2),
            "{w:?}"
        );
        l.set_kbps(0);
        assert_eq!(l.reserve(1), Duration::ZERO);
        assert_eq!(l.kbps(), 0);
    }
}
