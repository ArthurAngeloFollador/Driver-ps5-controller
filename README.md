# driver-controller

Driver em Rust para eventos **HID** (*Human Interface Device*) de controles de videogame.
O mesmo código de decodificação roda em **Linux** e em um ambiente **bare-metal simulado**
(RISC-V no QEMU), para que testes e benchmarks sejam comparáveis.

* **Controle oficial dos testes:** PS4 (DualShock 4).
* **Controle usado no desenvolvimento:** Xbox Series X|S.

> Este README assume pouco conhecimento prévio de Rust ou de HID. Se for seu primeiro
> contato, leia as seções na ordem; o código-fonte também está bastante comentado em português.

## Sumário

1. [Como funciona, em uma página](#1-como-funciona-em-uma-página)
2. [Pré-requisitos](#2-pré-requisitos)
3. [Como rodar](#3-como-rodar)
4. [Como testar](#4-como-testar)
5. [Benchmarks](#5-benchmarks)
6. [Arquitetura](#6-arquitetura)
7. [Guia rápido para quem está aprendendo](#7-guia-rápido-para-quem-está-aprendendo)
8. [Concessões e limitações](#8-concessões-e-limitações)
9. [Solução de problemas](#9-solução-de-problemas)

---

## 1. Como funciona, em uma página

Quando você aperta um botão, o controle envia ao computador um pacote de bytes chamado
**relatório HID**. O DualShock 4, por exemplo, manda ~250 por segundo, com a posição dos
analógicos, os botões apertados etc., em um formato específico do fabricante.

O projeto faz a tradução desses bytes para um estado legível e igual para qualquer controle:

```
 bytes do controle ──► decodificador (hid-core) ──► ControllerState ──► eventos
 (relatório HID)        específico por modelo        botões, analógicos     "botão A pressionado"
                                                     gatilhos, direcional
```

A parte de decodificação (`hid-core`) não usa sistema operacional (`no_std`): não abre
arquivos, não aloca memória e não lê relógio. Por isso o **mesmo código** roda:

* no **Linux**, lendo um controle de verdade (`hidraw`/`evdev`) ou arquivos de teste;
* em um **firmware bare-metal** (RISC-V) executado dentro do QEMU, de onde medimos o
  custo em instruções, a latência e o uso de CPU simulados.

## 2. Pré-requisitos

| Item | Para quê | Como obter |
|---|---|---|
| Rust (edição 2024, versão recente) | compilar tudo | <https://rustup.rs> |
| Alvo `riscv32imac-unknown-none-elf` | compilar o firmware bare-metal | `rustup target add riscv32imac-unknown-none-elf` |
| `qemu-system-riscv32` | simular o bare-metal | Arch/CachyOS: `sudo pacman -S qemu-system-riscv` |
| Um controle (opcional) | testes ao vivo | PS4 por USB, ou Xbox por USB/Bluetooth |

Tudo, exceto a simulação, funciona sem QEMU e sem controle: os testes automáticos usam
dados sintéticos.

## 3. Como rodar

Todos os comandos abaixo são executados na raiz do projeto. O programa de linha de comando
se chama `hidctl` (`cargo run -p hid-linux -- ARGUMENTOS`; tudo depois de `--` vai para ele).

### 3.1 Ver quais controles o Linux enxerga

```sh
cargo run -p hid-linux -- list
```

Mostra os nós `hidraw` (bytes crus) e os gamepads `evdev`. Anote o caminho do seu controle.

### 3.2 Ver o controle funcionando ao vivo

**Xbox ligado por USB** (usa `evdev`, pois nesse modo o Xbox não é HID):

```sh
cargo run -p hid-linux -- watch --evdev /dev/input/eventN --changes
```

**PS4** (usa `hidraw`, que decodifica os bytes crus com o nosso decodificador):

```sh
cargo run -p hid-linux -- watch --hidraw /dev/hidrawN --kind ps4 --changes
```

* `--changes` mostra só os eventos (`+ south`, `- south`, `axis lx = 1234`); sem ele, mostra
  o estado completo a cada relatório.
* `--secs N` limita a duração. Sem isso, rode até apertar `Ctrl-C`.
* No fim é impresso um resumo: relatórios, erros, taxa em Hz e o hash dos estados.

### 3.3 Permissão de acesso ao PS4 (`hidraw`)

Por padrão só o `root` lê `/dev/hidraw*`. Crie uma regra do `udev` e reconecte o controle:

```sh
# /etc/udev/rules.d/70-ps4.rules
KERNEL=="hidraw*", ATTRS{idVendor}=="054c", TAG+="uaccess"
```

```sh
sudo udevadm control --reload && sudo udevadm trigger
```

### 3.4 Gravar e reproduzir uma sessão real

```sh
mkdir -p fixtures/real
cargo run -p hid-linux -- record --hidraw /dev/hidrawN --kind ps4 \
    --out fixtures/real/ps4-sessao.hidrec --secs 15     # mexa em tudo durante a gravação
cargo run -p hid-linux -- replay fixtures/real/ps4-sessao.hidrec --print
```

Uma gravação reproduz **exatamente** os mesmos bytes quantas vezes quiser, sem o controle
conectado. `replay` termina com erro se algum relatório não puder ser decodificado, então
serve como teste de regressão.

### 3.5 Gerar dados sintéticos (sem controle)

```sh
cargo run -p hid-linux -- fixtures fixtures            # conjunto padrão (PS4 e Xbox)
cargo run -p hid-linux -- gen --kind ps4 --scenario mixed --out /tmp/x.hidrec
cargo run -p hid-linux -- replay /tmp/x.hidrec --print
```

Cenários: `idle` (parado), `sweep` (analógicos em círculo), `mash` (botões aleatórios),
`triggers` (gatilhos) e `mixed` (tudo junto). Use `--ps4-bt` para gerar o formato Bluetooth
do PS4 (com CRC). A geração é determinística: mesma semente, mesmos bytes.

### 3.6 Rodar a simulação bare-metal

```sh
scripts/sim.sh
scripts/sim.sh --clock 100 --cpi 1.5        # outro clock (MHz) e CPI pessimista
```

O script compila o firmware, roda no QEMU, confere que o resultado é **idêntico** ao do
Linux e imprime instruções, latência e uso de CPU. Opções: `--clock MHZ[,MHZ...]`,
`--cpi F`, `--irq-instr N` (custo de interrupção) e `--rate HZ`. Se o QEMU não estiver no
`PATH`, use `QEMU=/caminho/qemu-system-riscv32 scripts/sim.sh`.

## 4. Como testar

```sh
cargo test --workspace                 # todos os testes automáticos (não precisam de hardware)
cargo test -p hid-core                 # só os do decodificador
cargo clippy --workspace --all-targets # sugestões de estilo e bugs comuns
```

O que os testes garantem:

| Teste | Garante |
|---|---|
| `ps4_known_usb_report`, `xbox_known_report` | bytes montados à mão decodificam para os valores certos |
| `ps4_bluetooth_crc` | pacote Bluetooth corrompido é rejeitado (CRC) |
| `malformed_input_never_panics` | nenhum relatório de qualquer tamanho/conteúdo causa pânico |
| `error_leaves_state_untouched` | erro de decodificação não estraga o estado anterior |
| `diff_events`, `queue_overflow_counts_drops` | geração de eventos, zona morta e fila cheia |
| `roundtrip_every_scenario_both_devices` | estado → bytes → estado volta idêntico (codificador e decodificador concordam) |
| `recording_roundtrip` | gravar e ler `.hidrec` não altera nada |
| `corrupt_reports_are_counted_not_fatal` | relatórios ruins são contados, não derrubam o programa |

Além dos testes automáticos, há três verificações manuais:

1. **Controle real:** `watch ... --changes` e confira se cada botão físico aparece com o
   nome certo (`south` = A/Cruz, `west` = X/Quadrado...).
2. **Gravação real:** grave o PS4 (3.4) e rode `replay`; deve terminar sem erros.
3. **Simulação × Linux:** `scripts/sim.sh` deve terminar com
   `OK: bare-metal and host decoded every fixture to bit-identical states.`

## 5. Benchmarks

Dois tipos de medida, complementares:

```sh
cargo bench -p hid-bench --bench decode     # Linux: tempo real (Criterion)
scripts/sim.sh                              # bare-metal simulado: instruções, latência, CPU
```

* O **Criterion** mede tempo real nesta máquina (ns por relatório). Bom para comparar
  versões do código entre si.
* A **simulação** conta instruções retiradas no QEMU com `-icount`, o que é
  **determinístico** (rodar duas vezes dá o mesmo número). Mede quatro etapas por relatório:
  `overhead` (custo de medir), `walk` (custo do ambiente), `decode` e `pipeline`
  (decodificar + comparar estados + esvaziar eventos). O `hidctl sim-report` converte isso em
  latência e uso de CPU para os clocks e o CPI que você escolher.

Exemplo de leitura: o PS4 por Bluetooth custa ~12× mais instruções que por USB por causa do
CRC; é o primeiro candidato a otimização.

Compare **proporções**, não valores absolutos entre as duas medidas (veja as concessões).

## 6. Arquitetura

```
driver-controller/
├── Cargo.toml                workspace (vários crates compilados juntos)
├── crates/
│   ├── hid-core/             no_std, sem alloc, sem unsafe
│   │   └── src/  state.rs    estado normalizado (botões, analógicos, gatilhos, direcional)
│   │             ps4.rs      decodificador do DualShock 4 (USB 0x01 e Bluetooth 0x11 + CRC)
│   │             xbox.rs     decodificador do Xbox Series (Bluetooth HID 0x01)
│   │             diff.rs     estado antigo → novo = eventos; fila de tamanho fixo
│   │             crc32.rs    CRC-32 por tabela (calculada em tempo de compilação)
│   ├── hid-testkit/          o ambiente de testes genérico (std)
│   │   └── src/  lib.rs      trait Source: tudo que produz relatórios é uma fonte
│   │             scenario.rs cenários sintéticos determinísticos → bytes reais de cada controle
│   │             record.rs   formato de gravação .hidrec
│   │             harness.rs  executa fonte → decodificador e coleta estatísticas
│   │             rng.rs      números pseudoaleatórios reproduzíveis
│   ├── hid-linux/            frontend Linux: o programa `hidctl`
│   │   └── src/  main.rs     subcomandos (list, watch, record, replay, gen, fixtures, ...)
│   │             sources.rs  fontes ao vivo: hidraw (bytes crus) e evdev (eventos do kernel)
│   │             simreport.rs análise da simulação: instruções → latência e CPU
│   ├── hid-bench/            benchmarks Criterion (tempo real no Linux)
│   └── hid-baremetal/        firmware RISC-V para o QEMU (fora do workspace; compila à parte)
├── fixtures/                 arquivos de teste gerados (não vão para o git); capturas reais
│                             ficam em fixtures/real/
└── scripts/sim.sh            compila o firmware, roda no QEMU e imprime o relatório
```

### Fluxo de dados

```
 FONTES (trait Source)                                     CONSUMIDORES
 ┌──────────────────────────┐
 │ cenário sintético        │──┐
 │ arquivo .hidrec          │──┤   bytes     ┌───────────────┐    estado    ┌─────────────┐
 │ /dev/hidraw* (PS4)       │──┼───────────► │ hid-core      │ ───────────► │ diff/eventos│──► hidctl
 │ blob embutido (firmware) │──┘             │ decode()      │              └─────────────┘   benchmarks
 │ /dev/input/event* (Xbox) │──────────────► │ (já é estado) │                                firmware
 └──────────────────────────┘   estado       └───────────────┘
```

O evdev entrega estado já interpretado pelo kernel, por isso pula o decodificador.

### Decisões de projeto

* **Núcleo `no_std`:** o mesmo código roda com e sem sistema operacional, então as medidas
  de Linux e bare-metal falam do mesmo programa.
* **Decodificador como função pura** (bytes → estado): sem E/S nem relógio, logo é fácil de
  testar, de medir e de reaproveitar.
* **Entrada inválida nunca causa pânico:** vira `DecodeError`, e o estado anterior é preservado.
* **Fila de eventos de tamanho fixo:** sem `Vec`, porque o bare-metal não tem alocador.
* **Dados sintéticos passam pelos codificadores reais** (`encode`), então os testes de
  ida e volta pegam divergências de formato.
* **Simulação por contagem de instruções:** determinística, ao contrário de medir tempo real.

## 7. Guia rápido para quem está aprendendo

Ordem sugerida de leitura (cada arquivo tem a explicação em português no topo):

1. `crates/hid-core/src/state.rs`: os tipos de dados (`ControllerState`, `Buttons`, `Hat`).
2. `crates/hid-core/src/lib.rs`: o `trait ReportDecoder` e o `enum DecodeError`.
3. `crates/hid-core/src/ps4.rs`: o coração do projeto, com a tabela de bytes do relatório
   e o decodificador (bytes, deslocamentos e máscaras de bits).
4. `crates/hid-core/tests/decode.rs`: exemplos de uso e o que cada teste garante.
5. `crates/hid-testkit/src/scenario.rs` e `harness.rs`: como o ambiente de testes funciona.
6. `crates/hid-linux/src/main.rs` e `sources.rs`: a CLI e a leitura de dispositivos reais.
7. `crates/hid-baremetal/src/main.rs`: como é um programa sem sistema operacional.

Vocabulário mínimo de Rust usado no projeto:

| Termo | Significado aqui |
|---|---|
| *crate* | um pacote Rust (cada pasta em `crates/`) |
| `&[u8]` | uma "visão" emprestada de bytes (é assim que um relatório chega ao decodificador) |
| `&mut x` | permissão temporária para modificar `x` |
| `Result<T, E>` e `?` | ou `Ok(valor)` ou `Err(erro)`; o `?` devolve o erro para quem chamou |
| `enum` e `match` | tipo com variantes fixas; o compilador obriga a tratar todas |
| `trait` | uma interface (ex.: "qualquer coisa que decodifica relatórios") |
| `#![no_std]` | sem a biblioteca padrão (sem SO, sem heap) |

Experimentos para aprender mexendo (rode `cargo test -p hid-core` após cada um):

1. Em `ps4.rs`, troque `>> 5` por `>> 6` na linha do botão Cruz e veja o teste falhar.
2. Troque a semente do CRC (`BT_CRC_SEED`) e rode `replay fixtures/ps4bt-mixed.hidrec`.
3. Escreva um teste novo copiando `ps4_known_usb_report` com outros botões, calculando os
   bytes à mão a partir da tabela em `ps4.rs`.
4. Exercício: exponha o contador de relatórios do PS4 (`byte 7 >> 2`) em `ControllerState`.

Hábitos úteis: `cargo check` (rápido, só verifica tipos), `cargo clippy` (dicas de estilo) e
`cargo doc --open -p hid-core` (documentação navegável gerada dos comentários).

## 8. Concessões e limitações

Decisões conscientes e pontos ainda não resolvidos:

**Formatos dos controles**

* Os layouts de bytes do **PS4** (USB e Bluetooth, inclusive o CRC) e do **Xbox
  Bluetooth** foram escritos a partir de documentação e drivers públicos e validados com
  relatórios **sintéticos**. Ainda **não foram confrontados com uma captura real**. A
  primeira tarefa com o hardware é gravar uma sessão do PS4 (seção 3.4) e conferir.
* O **Xbox por USB não é HID** (usa o protocolo GIP/XInput, tratado pelo driver `xpad` do
  kernel). Por isso, no USB, lemos o Xbox via **evdev** (o kernel já interpreta), e o
  decodificador de bytes do Xbox só vale para Bluetooth. O caminho evdev não exercita o
  nosso decodificador.
* **Não** há decodificação genérica a partir do *descritor de relatório* HID: cada modelo
  tem decodificador próprio. É mais simples e rápido, mas cada novo controle exige código.
* Ainda não lidamos com gyro/acelerômetro, touchpad, bateria, vibração (saída) nem LEDs.

**Simulação bare-metal**

* O QEMU conta instruções, **não** modela pipeline, cache, esperas de memória nem
  interrupções reais. Latência e CPU em µs são, portanto, **limite inferior**. Use `--cpi`
  e `--irq-instr` para ser mais pessimista. Valores relativos (ex.: Bluetooth × USB) são a
  parte confiável.
* O alvo é **RISC-V 32 bits**. Um Cortex-M (ARM) teria contagens de instruções diferentes.
* **Não há USB host real no bare-metal:** o firmware reproduz relatórios embutidos, então
  **não mede latência de USB nem de Bluetooth**, só o custo de processamento do driver.
  Um driver USB host completo exigiria hardware real.
* Os números absolutos têm um ruído de algumas instruções que muda com o layout do código
  gerado; compare execuções feitas com a mesma compilação.

**Benchmarks**

* Tempo real (Criterion) e contagem de instruções (QEMU) medem coisas diferentes e não
  são comparáveis em valor absoluto. Exemplo real: o CRC pesa ~29× no PC (execução serial)
  mas ~12× no simulador.
* A latência "ponta a ponta" (do aperto do botão até o estado no programa) ainda não é
  medida; só o custo de processamento.

**Projeto**

* Cenários sintéticos são plausíveis, mas não substituem gravações de uso real.
* O decodificador do Xbox não verifica a faixa de valores dos gatilhos além de mascarar
  10 bits.
* Os arquivos de `fixtures/` são gerados e ignorados pelo git (rode `hidctl fixtures
  fixtures` ou `scripts/sim.sh`); apenas gravações reais em `fixtures/real/` devem ir para o
  repositório.
* O firmware fica fora do workspace do Cargo (compila para outra arquitetura), então
  `cargo build --workspace` **não** o compila; use `scripts/sim.sh`.

## 9. Solução de problemas

| Sintoma | Causa provável e solução |
|---|---|
| `hidctl list` mostra `(no permission)` | falta a regra de udev (seção 3.3) |
| `watch` imprime `samples 0` | nada foi pressionado durante a execução, ou o caminho do dispositivo está errado (confira com `list`) |
| `qemu-system-riscv32 not found` | instale o QEMU ou defina `QEMU=/caminho/qemu-system-riscv32` |
| `can't find crate for core` ao compilar o firmware | `rustup target add riscv32imac-unknown-none-elf` |
| `replay` termina com erro `N reports failed to decode` | os bytes não batem com o `--kind` ou o formato; veja as contagens de CRC/ID/tamanho no resumo |
| `sim.sh` termina com `MISMATCH` | o firmware e o Linux decodificaram de forma diferente: bug real, investigue o último estado impresso |
| Botão com nome errado no `watch --evdev` | ajuste a tabela `button_for` em `crates/hid-linux/src/sources.rs` |

## Licença

Distribuído sob a licença MIT. Veja o arquivo [LICENSE](LICENSE).
