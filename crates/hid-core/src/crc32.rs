//! CRC-32 (IEEE 802.3, refletido, polinômio 0xEDB88320), implementado por tabela.
//!
//! # O que é um CRC?
//!
//! Um CRC (*Cyclic Redundancy Check*) é uma "impressão digital" de um bloco de bytes.
//! O transmissor calcula o CRC e o anexa ao pacote; o receptor recalcula e compara. Se
//! forem diferentes, algum bit foi corrompido no caminho. Os relatórios **Bluetooth** do
//! DualShock 4 terminam com um CRC de 4 bytes (no USB não há, pois o próprio protocolo
//! USB já detecta erros).
//!
//! # Como funciona a tabela
//!
//! Calcular o CRC bit a bit é lento. O truque clássico é pré-calcular, para cada um dos
//! 256 valores possíveis de um byte, o resultado de processar 8 bits de uma vez. A tabela
//! (1 KiB) é montada **em tempo de compilação** pela `const fn` abaixo, então não custa
//! nada na execução. Este é o algoritmo "byte a byte", o mais simples; nos benchmarks ele
//! aparece como o maior custo dos relatórios Bluetooth e é um bom candidato a otimização.

/// Monta a tabela de 256 entradas. `const fn` = executada pelo compilador, não pelo programa.
const fn make_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0;
    // (`while` em vez de `for`: laços `for` ainda não são permitidos em `const fn`.)
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        // Processa os 8 bits do byte `i`: desloca e, se o bit saindo era 1, aplica o polinômio.
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

static TABLE: [u32; 256] = make_table();

/// Continua um cálculo de CRC com mais bytes.
///
/// Comece com `0xFFFF_FFFF` e inverta (`!`) o valor final; veja [`crc32`] para o caso
/// simples. Expor `update` permite calcular o CRC de dados "em pedaços" sem juntá-los
/// (o PS4 faz isso: um byte de semente `0xA1` e depois o relatório).
#[inline]
pub fn update(mut crc: u32, data: &[u8]) -> u32 {
    for &b in data {
        crc = TABLE[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc
}

/// CRC-32 padrão de `data` (o mesmo valor do `crc32` do zlib, do Ethernet, do PNG...).
///
/// Verificação: o CRC de `b"123456789"` é `0xCBF43926`, teste que existe em `tests/decode.rs`.
#[inline]
pub fn crc32(data: &[u8]) -> u32 {
    !update(0xFFFF_FFFF, data)
}
