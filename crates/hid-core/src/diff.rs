//! De "estado" para "eventos": o que mudou entre dois relatórios consecutivos?
//!
//! Um controle envia o **estado completo** a cada relatório ("estes botões estão
//! apertados agora"). Já um jogo ou aplicação normalmente quer **eventos** ("o botão A
//! acabou de ser pressionado"). Este módulo faz essa conversão comparando o estado antigo
//! com o novo.
//!
//! Não usamos `Vec` (exigiria alocação dinâmica, indisponível em bare-metal). No lugar,
//! [`EventQueue`] é uma fila de tamanho fixo.

use crate::state::{Buttons, ControllerState, Hat};

/// Algo que mudou no controle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Um botão foi pressionado. O valor é a máscara de bit do botão (ex.: `Buttons::SOUTH`).
    ButtonDown(u32),
    /// Um botão foi solto.
    ButtonUp(u32),
    /// O direcional (D-pad) mudou de direção.
    Hat(Hat),
    /// Um eixo mudou. O primeiro número é o índice do eixo
    /// (0=lx, 1=ly, 2=rx, 3=ry, 4=lt, 5=rt) e o segundo o novo valor.
    Axis(u8, i32),
}

/// Capacidade da fila. 32 eventos cobrem com folga o que cabe em um único relatório
/// (15 botões + direcional + 6 eixos = 22 no pior caso).
pub const QUEUE_CAP: usize = 32;

/// Fila FIFO (primeiro a entrar, primeiro a sair) de tamanho fixo, sem alocação.
///
/// É um "buffer circular": os eventos ficam em um array e dois números (`head` e `len`)
/// dizem onde a fila começa e quantos itens tem. Se a fila encher, o evento novo é
/// descartado e `dropped` é incrementado, o que permite detectar perda de eventos.
#[derive(Debug, Clone)]
pub struct EventQueue {
    buf: [Event; QUEUE_CAP],
    head: usize,
    len: usize,
    /// Quantos eventos foram descartados por falta de espaço.
    pub dropped: u32,
}

impl Default for EventQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl EventQueue {
    /// Cria uma fila vazia. (`const fn`: pode ser usada em `static`, sem custo de execução.)
    pub const fn new() -> Self {
        EventQueue { buf: [Event::Hat(Hat::Neutral); QUEUE_CAP], head: 0, len: 0, dropped: 0 }
    }

    /// Coloca um evento no fim da fila (ou o descarta, se estiver cheia).
    #[inline]
    pub fn push(&mut self, e: Event) {
        if self.len == QUEUE_CAP {
            self.dropped = self.dropped.saturating_add(1);
            return;
        }
        // `% QUEUE_CAP` faz o índice "dar a volta" no fim do array (buffer circular).
        self.buf[(self.head + self.len) % QUEUE_CAP] = e;
        self.len += 1;
    }

    /// Tira o evento mais antigo da fila, ou `None` se estiver vazia.
    #[inline]
    pub fn pop(&mut self) -> Option<Event> {
        if self.len == 0 {
            return None;
        }
        let e = self.buf[self.head];
        self.head = (self.head + 1) % QUEUE_CAP;
        self.len -= 1;
        Some(e)
    }

    /// Quantos eventos estão esperando.
    pub fn len(&self) -> usize {
        self.len
    }

    /// `true` se não há eventos esperando.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Coloca na fila os eventos que transformam `old` em `new`.
///
/// `deadband` (zona morta) evita ruído: analógicos reais tremem alguns pontos mesmo
/// parados, então um eixo só gera evento se mudou **mais** que `deadband`.
#[inline]
pub fn diff(old: &ControllerState, new: &ControllerState, deadband: u16, q: &mut EventQueue) {
    // XOR deixa em 1 exatamente os bits que são diferentes entre o estado antigo e o novo.
    let changed = old.buttons.0 ^ new.buttons.0;
    if changed != 0 {
        let mut bits = changed;
        while bits != 0 {
            // Isola o bit 1 mais baixo, olha se no estado novo ele está ligado
            // (pressionado) ou desligado (solto), depois o apaga de `bits` e repete.
            let m = bits.isolate_lowest_one();
            bits &= bits - 1;
            if new.buttons.0 & m != 0 {
                q.push(Event::ButtonDown(m));
            } else {
                q.push(Event::ButtonUp(m));
            }
        }
    }
    if old.hat != new.hat {
        q.push(Event::Hat(new.hat));
    }
    // Os 6 eixos em arrays para podermos percorrê-los com um laço.
    let axes_old = [old.lx as i32, old.ly as i32, old.rx as i32, old.ry as i32, old.lt as i32, old.rt as i32];
    let axes_new = [new.lx as i32, new.ly as i32, new.rx as i32, new.ry as i32, new.lt as i32, new.rt as i32];
    let mut i = 0;
    while i < 6 {
        if (axes_new[i] - axes_old[i]).unsigned_abs() > deadband as u32 {
            q.push(Event::Axis(i as u8, axes_new[i]));
        }
        i += 1;
    }
}

// Mantém o `use` de `Buttons` válido (o módulo o referencia na documentação).
#[allow(dead_code)]
fn _assert_buttons_used(_: Buttons) {}
