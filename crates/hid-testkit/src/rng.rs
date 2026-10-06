//! Gerador de números pseudoaleatórios minúsculo (xorshift64*).
//!
//! Por que não usar a biblioteca `rand`? Para não adicionar dependências a algo tão
//! simples e, principalmente, para termos **reprodutibilidade total**: a mesma semente
//! sempre gera a mesma sequência, em qualquer máquina. Assim um teste que falha pode ser
//! repetido idêntico, e os cenários do Linux e da simulação bare-metal são os mesmos.
//!
//! Não é seguro para criptografia (e não precisa ser): só queremos "bagunça previsível".

#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    /// Cria o gerador. A semente 0 é trocada por 1, pois o algoritmo não funciona com 0.
    pub fn new(seed: u64) -> Self {
        Rng(seed.max(1))
    }

    /// Próximo número de 64 bits (embaralha o estado com deslocamentos e XOR).
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Próximo número de 32 bits (usa os bits altos, que têm melhor qualidade).
    pub fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    /// Número uniforme em `0..n` (precisa `n > 0`).
    pub fn below(&mut self, n: u32) -> u32 {
        self.next_u32() % n
    }

    /// `true` com probabilidade `per_mille / 1000` (ou seja, em "por mil": 150 = 15%).
    pub fn chance(&mut self, per_mille: u32) -> bool {
        self.below(1000) < per_mille
    }

    /// Preenche `buf` com bytes aleatórios.
    pub fn fill(&mut self, buf: &mut [u8]) {
        for b in buf {
            *b = self.next_u32() as u8;
        }
    }
}
