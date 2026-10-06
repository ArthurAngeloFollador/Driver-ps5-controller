//! `hid-testkit`: o ambiente de testes genérico.
//!
//! A ideia central: **tudo que produz relatórios HID é uma [`Source`] (fonte)**. Pode ser
//! um arquivo gravado, um cenário sintético gerado por código, um `/dev/hidraw*` ao vivo
//! ou um controle lido via evdev. O mesmo decodificador consome qualquer uma delas, então
//! podemos testar sem ter o controle na mão, repetir exatamente a mesma sessão quantas
//! vezes quisermos e comparar Linux com bare-metal usando os mesmos bytes.
//!
//! # Módulos
//!
//! * [`scenario`]: gera "comportamentos de jogador" (analógicos girando, botões
//!   martelados...) e os converte em relatórios no formato real de cada controle.
//! * [`record`]: formato de arquivo `.hidrec` para gravar e reproduzir sessões.
//! * [`harness`]: passa uma fonte por um decodificador e coleta estatísticas.
//! * [`rng`]: gerador de números pseudoaleatórios determinístico (mesma semente, mesmo
//!   resultado), para que os testes sejam reproduzíveis.

pub mod harness;
pub mod record;
pub mod rng;
pub mod scenario;

use hid_core::ControllerState;
use std::io;

/// O conteúdo de uma amostra.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Payload {
    /// Um relatório HID cru, exatamente como saiu do dispositivo (primeiro byte = ID do
    /// relatório). Precisa passar por um decodificador.
    Report(Vec<u8>),
    /// Um estado já normalizado. Vem de fontes que ficam *acima* da camada HID, como o
    /// evdev do Linux, onde o kernel já interpretou os bytes por nós.
    State(ControllerState),
}

/// Uma leitura do controle: o conteúdo mais o instante em que chegou.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sample {
    /// Nanossegundos desde o início do fluxo.
    pub t_ns: u64,
    pub payload: Payload,
}

/// Algo que entrega amostras, uma de cada vez.
pub trait Source {
    /// Devolve a próxima amostra, `Ok(None)` quando o fluxo acabou, ou `Err` se a leitura
    /// falhou (ex.: controle desconectado).
    fn next(&mut self) -> io::Result<Option<Sample>>;
}

/// Fonte que lê de uma lista em memória. Útil em testes.
pub struct VecSource(pub std::vec::IntoIter<Sample>);

impl VecSource {
    pub fn new(v: Vec<Sample>) -> Self {
        VecSource(v.into_iter())
    }
}

impl Source for VecSource {
    fn next(&mut self) -> io::Result<Option<Sample>> {
        Ok(self.0.next())
    }
}
