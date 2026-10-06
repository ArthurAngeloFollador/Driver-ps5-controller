//! O "harness" (arcabouço de teste): conecta uma fonte a um decodificador e conta o que
//! acontece no caminho.

use crate::{Payload, Source};
use hid_core::state::FNV_OFFSET;
use hid_core::{ControllerState, DecodeError, EventQueue, ReportDecoder, diff};
use std::io;

/// Estatísticas de uma execução.
#[derive(Debug, Default, Clone)]
pub struct Stats {
    /// Quantas amostras a fonte entregou.
    pub samples: u64,
    /// Quantas foram decodificadas com sucesso.
    pub decoded: u64,
    /// Quantas falharam (a soma dos três contadores seguintes).
    pub errors: u64,
    /// Falhas por CRC inválido (dados corrompidos).
    pub bad_checksum: u64,
    /// Falhas por ID de relatório desconhecido.
    pub unknown_id: u64,
    /// Falhas por relatório curto demais.
    pub too_short: u64,
    /// Total de eventos gerados (botão pressionado, eixo movido...).
    pub events: u64,
    /// Eventos perdidos por a fila ter enchido (deveria ser sempre 0).
    pub dropped_events: u64,
    /// Instante da primeira amostra, em ns.
    pub first_t_ns: Option<u64>,
    /// Instante da última amostra, em ns.
    pub last_t_ns: u64,
    /// O último estado decodificado.
    pub last_state: ControllerState,
    /// Hash FNV-1a de todos os estados decodificados (veja `ControllerState::fold_hash`).
    /// Dois ambientes que decodificaram igual produzem o mesmo hash.
    pub state_hash: u64,
}

impl Stats {
    /// Duração da sessão, em segundos.
    pub fn duration_s(&self) -> f64 {
        (self.last_t_ns - self.first_t_ns.unwrap_or(0)) as f64 / 1e9
    }

    /// Taxa média de relatórios por segundo (Hz).
    pub fn rate_hz(&self) -> f64 {
        let d = self.duration_s();
        if d > 0.0 { (self.samples.saturating_sub(1)) as f64 / d } else { 0.0 }
    }
}

/// Consome a fonte até o fim, decodificando cada amostra.
///
/// `on_state` é chamada a cada relatório decodificado com sucesso, recebendo o instante,
/// o novo estado e a fila com os eventos gerados por ele (a fila é esvaziada depois do
/// callback, então a função pode consumi-la ou ignorá-la). `deadband` é a zona morta dos
/// eixos (veja `hid_core::diff`).
pub fn run<S, D, F>(src: &mut S, dec: &mut D, deadband: u16, mut on_state: F) -> io::Result<Stats>
where
    S: Source + ?Sized,
    D: ReportDecoder + ?Sized,
    F: FnMut(u64, &ControllerState, &mut EventQueue),
{
    let mut st = Stats { state_hash: FNV_OFFSET, ..Stats::default() };
    let mut cur = ControllerState::default();
    let mut q = EventQueue::new();
    while let Some(s) = src.next()? {
        st.samples += 1;
        st.first_t_ns.get_or_insert(s.t_ns);
        st.last_t_ns = s.t_ns;
        // Decodificamos para uma cópia (`next`), assim um relatório ruim não estraga `cur`.
        let mut next = cur;
        let ok = match &s.payload {
            Payload::Report(r) => match dec.decode(r, &mut next) {
                Ok(()) => true,
                Err(e) => {
                    st.errors += 1;
                    match e {
                        DecodeError::BadChecksum => st.bad_checksum += 1,
                        DecodeError::UnknownReportId(_) => st.unknown_id += 1,
                        DecodeError::TooShort { .. } => st.too_short += 1,
                    }
                    false
                }
            },
            // Fontes como o evdev já entregam o estado pronto; não há o que decodificar.
            Payload::State(s) => {
                next = *s;
                true
            }
        };
        if !ok {
            continue;
        }
        st.decoded += 1;
        st.state_hash = next.fold_hash(st.state_hash);
        diff(&cur, &next, deadband, &mut q);
        st.events += q.len() as u64;
        on_state(s.t_ns, &next, &mut q);
        while q.pop().is_some() {}
        cur = next;
    }
    st.dropped_events = q.dropped as u64;
    st.last_state = cur;
    Ok(st)
}
