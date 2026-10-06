//! Estado do controle, independente de modelo.
//!
//! Cada fabricante organiza os bytes do relatório de um jeito diferente (o PS4 coloca o
//! botão Cruz em um bit, o Xbox coloca o botão A em outro, os analógicos têm 8 bits em um
//! e 16 bits no outro...). Para que o resto do programa não precise saber disso, **todo
//! decodificador converte para os tipos deste módulo**.

/// Conjunto de botões, guardado como uma máscara de bits em um `u32`.
///
/// Cada botão ocupa **um bit**: se o bit está em 1, o botão está apertado. Assim, 32
/// botões cabem em um único número e comparar dois estados é uma operação só.
///
/// Os nomes são "lógicos": usamos a nomenclatura do Xbox, com o equivalente do PlayStation
/// nos comentários. `SOUTH/EAST/WEST/NORTH` são os quatro botões de ação nomeados pela
/// **posição física** (sul = embaixo, norte = em cima), que é a convenção do Linux e evita
/// confusão entre Xbox (A, B, X, Y) e PlayStation (Cruz, Círculo, Quadrado, Triângulo).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Buttons(pub u32);

impl Buttons {
    // `1 << n` significa "um número com só o bit n ligado" (1<<0 = 1, 1<<1 = 2, 1<<2 = 4...).
    pub const SOUTH: u32 = 1 << 0; // A / Cruz (embaixo)
    pub const EAST: u32 = 1 << 1; // B / Círculo (direita)
    pub const WEST: u32 = 1 << 2; // X / Quadrado (esquerda)
    pub const NORTH: u32 = 1 << 3; // Y / Triângulo (em cima)
    pub const L1: u32 = 1 << 4; // LB / L1 (botão de ombro esquerdo)
    pub const R1: u32 = 1 << 5; // RB / R1 (botão de ombro direito)
    pub const L2: u32 = 1 << 6; // L2 digital (só PS4; os gatilhos do Xbox são apenas analógicos)
    pub const R2: u32 = 1 << 7; // R2 digital
    pub const SELECT: u32 = 1 << 8; // View (Xbox) / Share (PS4)
    pub const START: u32 = 1 << 9; // Menu (Xbox) / Options (PS4)
    pub const L3: u32 = 1 << 10; // clique no analógico esquerdo
    pub const R3: u32 = 1 << 11; // clique no analógico direito
    pub const GUIDE: u32 = 1 << 12; // botão central: logotipo Xbox / botão PS
    pub const TOUCHPAD: u32 = 1 << 13; // clique no touchpad do PS4
    pub const SHARE: u32 = 1 << 14; // botão Compartilhar do Xbox Series

    /// Nome legível de cada botão, para imprimir na CLI e em logs.
    pub const NAMES: [(&'static str, u32); 15] = [
        ("south", Self::SOUTH),
        ("east", Self::EAST),
        ("west", Self::WEST),
        ("north", Self::NORTH),
        ("l1", Self::L1),
        ("r1", Self::R1),
        ("l2", Self::L2),
        ("r2", Self::R2),
        ("select", Self::SELECT),
        ("start", Self::START),
        ("l3", Self::L3),
        ("r3", Self::R3),
        ("guide", Self::GUIDE),
        ("touchpad", Self::TOUCHPAD),
        ("share", Self::SHARE),
    ];

    /// `true` se **todos** os botões de `mask` estão apertados.
    ///
    /// Exemplo: `buttons.contains(Buttons::SOUTH | Buttons::R1)`.
    #[inline]
    pub fn contains(self, mask: u32) -> bool {
        self.0 & mask == mask
    }
}

/// Direção do direcional (D-pad, a "cruzeta"), em 8 direções mais o centro.
///
/// Os números são escolhidos para que `Neutral` seja 0 e as direções girem no sentido
/// horário a partir do norte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum Hat {
    #[default]
    Neutral = 0, // nada pressionado
    N = 1,
    NE = 2,
    E = 3,
    SE = 4,
    S = 5,
    SW = 6,
    W = 7,
    NW = 8,
}

impl Hat {
    /// Converte a codificação do PS4: 0 a 7 no sentido horário a partir do norte
    /// (0 = N, 1 = NE, 2 = E...). Qualquer outro valor (o controle usa 8) significa
    /// "nada pressionado".
    #[inline]
    pub fn from_cw8(v: u8) -> Hat {
        match v {
            0 => Hat::N,
            1 => Hat::NE,
            2 => Hat::E,
            3 => Hat::SE,
            4 => Hat::S,
            5 => Hat::SW,
            6 => Hat::W,
            7 => Hat::NW,
            _ => Hat::Neutral,
        }
    }

    /// Operação inversa de [`Hat::from_cw8`]; `Neutral` vira 8 (como o PS4 envia).
    /// Usada pelos geradores de relatórios de teste.
    #[inline]
    pub fn to_cw8(self) -> u8 {
        match self {
            Hat::Neutral => 8,
            h => h as u8 - 1,
        }
    }

    /// Converte a codificação do Xbox: 1 a 8 no sentido horário a partir do norte, com
    /// 0 significando "nada pressionado". É igual à do PS4, só que deslocada em 1.
    #[inline]
    pub fn from_cw1(v: u8) -> Hat {
        match v {
            1..=8 => Hat::from_cw8(v - 1),
            _ => Hat::Neutral,
        }
    }

    /// Operação inversa de [`Hat::from_cw1`].
    #[inline]
    pub fn to_cw1(self) -> u8 {
        self as u8
    }
}

/// O estado completo do controle em um instante, já normalizado.
///
/// Convenções (valem para qualquer controle, esse é o ponto deste tipo):
///
/// * **Analógicos** (`lx`, `ly`, `rx`, `ry`): `i16`, de `-32768` a `32767`, com o **centro
///   em 0**. Como no hardware, **cima e esquerda são negativos** (o eixo Y cresce para
///   baixo, como nas coordenadas de tela).
/// * **Gatilhos** (`lt`, `rt`): `u16`, de `0` (solto) a `65535` (apertado até o fim).
///   Os controles enviam 8 ou 10 bits, e nós reescalamos para 16 bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ControllerState {
    /// Botões apertados (veja [`Buttons`]).
    pub buttons: Buttons,
    /// Direção do direcional.
    pub hat: Hat,
    /// Analógico esquerdo, eixo horizontal (L = *left*, X = horizontal).
    pub lx: i16,
    /// Analógico esquerdo, eixo vertical.
    pub ly: i16,
    /// Analógico direito, eixo horizontal (R = *right*).
    pub rx: i16,
    /// Analógico direito, eixo vertical.
    pub ry: i16,
    /// Gatilho esquerdo (L2 / LT).
    pub lt: u16,
    /// Gatilho direito (R2 / RT).
    pub rt: u16,
    /// Carimbo de tempo do próprio controle, na unidade dele (PS4: pulsos de ~5,33 µs).
    /// Vale 0 em controles que não enviam isso. Serve para medir latência e perda de pacotes.
    pub device_time: u32,
}

impl ControllerState {
    /// Mistura todos os campos em um único número de 64 bits (hash FNV-1a).
    ///
    /// Usado para **provar que dois ambientes decodificaram exatamente o mesmo**: o Linux
    /// e a simulação bare-metal calculam este hash sobre os mesmos relatórios e os valores
    /// têm que ser idênticos. Passe `h = FNV_OFFSET` no começo e o resultado de cada
    /// chamada na seguinte.
    pub fn fold_hash(&self, mut h: u64) -> u64 {
        // Empacota os campos em palavras de 32 bits (dois `i16` por palavra).
        let fields: [u32; 8] = [
            self.buttons.0,
            self.hat as u32,
            self.lx as u16 as u32 | (self.ly as u16 as u32) << 16,
            self.rx as u16 as u32 | (self.ry as u16 as u32) << 16,
            self.lt as u32,
            self.rt as u32,
            self.device_time,
            0,
        ];
        for f in fields {
            for b in f.to_le_bytes() {
                // FNV-1a: XOR com o byte, depois multiplica pelo "primo FNV".
                h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01B3);
            }
        }
        h
    }
}

/// Valor inicial do hash FNV-1a de 64 bits (constante definida pelo algoritmo).
pub const FNV_OFFSET: u64 = 0xCBF2_9CE4_8422_2325;

/// Converte um analógico de 8 bits (0 a 255, centro em 128) para `i16` (centro em 0).
///
/// Como o PS4 usa 8 bits por eixo, `v << 8` leva o valor para a faixa de 16 bits; o XOR
/// com `i16::MIN` (inverte o bit mais significativo) desloca o centro de 128 para 0. A
/// conversão é **exatamente reversível** ([`axis_to_u8`]). O maior valor possível fica em
/// 32512, e não em 32767, porque cada passo do controle vale 256 unidades.
#[inline]
pub fn axis_u8(v: u8) -> i16 {
    ((v as i32) << 8) as i16 ^ i16::MIN
}

/// Inverso de [`axis_u8`]: volta para os 8 bits do controle, arredondando para o mais próximo.
/// Só é usado para **gerar** relatórios de teste.
#[inline]
pub fn axis_to_u8(v: i16) -> u8 {
    (((v as i32 + 32768) + 128) >> 8).min(255) as u8
}

/// Converte um analógico de 16 bits sem sinal (0 a 65535, centro em 32768, como no Xbox)
/// para `i16` com centro em 0.
#[inline]
pub fn axis_u16(v: u16) -> i16 {
    (v as i32 - 32768) as i16
}

/// Inverso de [`axis_u16`] (usado para gerar relatórios de teste).
#[inline]
pub fn axis_to_u16(v: i16) -> u16 {
    (v as i32 + 32768) as u16
}
