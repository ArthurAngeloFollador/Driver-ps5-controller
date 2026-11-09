//! `hid-core`: decodificação de relatórios HID de controles de videogame.
//!
//! # O que é HID?
//!
//! HID (*Human Interface Device*) é o padrão USB/Bluetooth usado por teclados, mouses e
//! controles. Quando você aperta um botão, o controle envia ao computador um pequeno
//! pacote de bytes chamado **relatório** (*report*). Por exemplo, o DualShock 4 manda
//! cerca de 250 relatórios por segundo, cada um com 64 bytes, descrevendo a posição dos
//! analógicos, os botões apertados e assim por diante.
//!
//! O trabalho deste crate é a parte "tradutora": receber esses bytes crus e transformá-los
//! em um [`ControllerState`], uma estrutura legível ("o botão X está apertado, o analógico
//! esquerdo está em tal posição"), igual para qualquer controle.
//!
//! # Por que `no_std`?
//!
//! `#![no_std]` diz ao compilador que **não vamos usar a biblioteca padrão do Rust**, isto
//! é, nada de arquivos, threads, relógio ou alocação dinâmica (`Vec`, `String`, `Box`).
//! Isso é necessário para rodar em *bare-metal* (um microcontrolador sem sistema
//! operacional). Como o código só usa `core` (a parte da linguagem que não depende de SO),
//! o **mesmo código** roda no Linux e na simulação bare-metal, o que torna as comparações
//! de desempenho justas.
//!
//! # Regras de ouro deste crate
//!
//! * Nenhuma E/S (não lê arquivo, não abre dispositivo) e nenhum relógio.
//! * Nenhuma alocação de memória dinâmica.
//! * Nenhum código `unsafe` (garantido por `#![forbid(unsafe_code)]` logo abaixo).
//! * Nenhum `panic!` com entrada arbitrária: bytes inválidos viram um [`DecodeError`].
//!
//! # Mapa dos módulos
//!
//! * [`state`]: o estado normalizado (botões, analógicos, gatilhos, direcional).
//! * [`ps4`]: decodificador do DualShock 4 (controle oficial dos testes).
//! * [`ps5`]: decodificador do DualSense (controle usado no experimento, via USB).
//! * [`xbox`]: decodificador do Xbox Series X|S via Bluetooth.
//! * [`mod@diff`]: compara dois estados e gera eventos ("botão pressionado", ...).
//! * [`crc32`]: soma de verificação usada nos relatórios Bluetooth do PS4.

#![no_std]
#![forbid(unsafe_code)]

// A feature opcional `std` (usada pelos crates do Linux) libera a biblioteca padrão.
// Em bare-metal ela fica desligada.
#[cfg(feature = "std")]
extern crate std;

pub mod crc32;
pub mod diff;
pub mod ps4;
pub mod ps5;
pub mod state;
pub mod xbox;

pub use diff::{Event, EventQueue, diff};
pub use state::{Buttons, ControllerState, Hat};

/// Motivos pelos quais um relatório não pôde ser decodificado.
///
/// Controles reais (e cabos ruins, e Bluetooth com interferência) às vezes entregam dados
/// quebrados. Em vez de travar, o decodificador devolve um destes erros e quem chamou
/// decide o que fazer (normalmente: ignorar o relatório e contar o erro).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    /// O relatório tem menos bytes do que o formato exige (`need` esperados, `got` recebidos).
    TooShort { need: usize, got: usize },
    /// O primeiro byte (o "ID do relatório") não é de um tipo que este decodificador conheça.
    UnknownReportId(u8),
    /// A verificação de integridade falhou (ex.: o CRC dos relatórios Bluetooth do PS4),
    /// ou seja, os dados chegaram corrompidos.
    BadChecksum,
}

/// Um decodificador específico de um modelo de controle: bytes entram, estado sai.
///
/// Um *trait* em Rust é como uma interface: define "o que um decodificador sabe fazer"
/// sem dizer como. Cada controle implementa o seu.
///
/// O contrato é ser **total**: qualquer sequência de bytes, mesmo lixo aleatório, resulta
/// em `Ok` ou `Err`, nunca em pânico. Os testes verificam isso.
pub trait ReportDecoder {
    /// Decodifica `report` (incluindo o byte do ID do relatório) e escreve em `out`.
    ///
    /// Se der erro, `out` **não é modificado**, então o estado anterior continua válido.
    fn decode(&mut self, report: &[u8], out: &mut ControllerState) -> Result<(), DecodeError>;
}

/// Qual família de controle gera um fluxo de relatórios.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Xbox Series X|S / Xbox One S ou mais novo, via **Bluetooth HID** (relatório 0x01).
    XboxBluetooth,
    /// DualShock 4 via USB (relatório 0x01) ou Bluetooth (relatório 0x11).
    Ps4,
    /// DualSense (PS5) via USB (relatório 0x01, 64 bytes).
    Ps5,
}

impl Kind {
    /// Nome curto, usado em mensagens e arquivos.
    pub fn name(self) -> &'static str {
        match self {
            Kind::XboxBluetooth => "xbox-bt",
            Kind::Ps4 => "ps4",
            Kind::Ps5 => "ps5",
        }
    }

    /// Converte o texto digitado na linha de comando (`ps4`, `xbox`, ...) em um `Kind`.
    pub fn parse(s: &str) -> Option<Kind> {
        match s {
            "xbox" | "xbox-bt" => Some(Kind::XboxBluetooth),
            "ps4" | "ds4" => Some(Kind::Ps4),
            "ps5" | "dualsense" => Some(Kind::Ps5),
            _ => None,
        }
    }
}

/// Decodificador "genérico": guarda qualquer um dos decodificadores concretos.
///
/// Em vez de usar generics ou objetos de trait (que exigiriam alocação), usamos um `enum`.
/// Assim a CLI, os benchmarks e o firmware escolhem o controle em tempo de execução sem
/// precisar de heap.
#[derive(Debug, Clone, Copy)]
pub enum AnyDecoder {
    Xbox(xbox::XboxBtDecoder),
    Ps4(ps4::Ps4Decoder),
    Ps5(ps5::Ps5Decoder),
}

impl AnyDecoder {
    /// Cria o decodificador correspondente ao tipo de controle.
    pub fn new(kind: Kind) -> Self {
        match kind {
            Kind::XboxBluetooth => AnyDecoder::Xbox(xbox::XboxBtDecoder),
            Kind::Ps4 => AnyDecoder::Ps4(ps4::Ps4Decoder::default()),
            Kind::Ps5 => AnyDecoder::Ps5(ps5::Ps5Decoder),
        }
    }
}

impl ReportDecoder for AnyDecoder {
    // `#[inline]` sugere ao compilador copiar este código para dentro de quem o chama,
    // eliminando o custo de uma chamada de função. Importa em código muito quente.
    #[inline]
    fn decode(&mut self, report: &[u8], out: &mut ControllerState) -> Result<(), DecodeError> {
        match self {
            AnyDecoder::Xbox(d) => d.decode(report, out),
            AnyDecoder::Ps4(d) => d.decode(report, out),
            AnyDecoder::Ps5(d) => d.decode(report, out),
        }
    }
}
