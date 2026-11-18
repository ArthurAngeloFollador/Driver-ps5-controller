# driver-controller

Código do trabalho **"Análise do comportamento de um controle de videogame USB-HID em
ambientes bare-metal e com sistema operacional"** (URI Campus Erechim, 2026).

O trabalho compara como um controle **Sony DualSense (PS5)**, ligado por cabo USB, tem seus
relatórios HID processados em dois ambientes, usando **latência** e **uso de CPU**:

* **Bare-metal:** um driver xHCI escrito em Rust para x86-64, sem sistema operacional
  (`baremetal-x86/`).
* **Linux:** Ubuntu Server 24.04.5 (kernel 6.18.55, driver `hid-playstation`, interface
  `hidraw`) com o programa `hidctl` (`crates/hid-linux/`).

Os dois usam o **mesmo decodificador de relatórios** em Rust (`Ps5Decoder`, em
`crates/hid-core/`), com a biblioteca padrão no Linux e em `#![no_std]` no bare-metal. Os dois
rodam em máquinas virtuais QEMU/KVM no mesmo computador, com a controladora xHCI emulada e o
controle repassado à VM (`usb-host`).

A latência é `L = T2 - T1`:

| Ponto | Linux | Bare-metal |
|---|---|---|
| **T1** | entrada do tratador de interrupção da xHCI (`bpftrace`, `irq:irq_handler_entry`) | entrada do tratador de interrupção da xHCI (`RDTSCP` + `LFENCE`) |
| **T2** | retorno do `read` no `hidctl bench` (`clock_gettime`, `CLOCK_MONOTONIC`) | fim da decodificação (`RDTSCP` + `LFENCE`) |

Cada rodada dura 50 s (5 s de aquecimento descartados, 45 s medidos), com o controle em
repouso, e são feitas 10 rodadas por cenário. Perdas e duplicidades são verificadas pelo
contador de relatórios do DualSense (byte 7).

## Ambiente de desenvolvimento

**VM Linux:** QEMU/KVM com 4 vCPUs, 4 GB de RAM e 30 GB de disco; Ubuntu 24.04.5 LTS Server,
acessado por SSH; kernel 6.18.55 compilado pela equipe, com suporte a Rust, a configuração
padrão do x86-64 somada a `kvm_guest.config` e os drivers HID ativados. O kernel precisa ter
`hid-playstation`, `hidraw`, xHCI, BTF (`/sys/kernel/btf/vmlinux`) e eBPF/kprobes, usados pelo
`bpftrace`. Escalonador padrão (EEVDF).

**VM bare-metal:** QEMU/KVM com 1 vCPU e 512 MB de RAM, sem sistema operacional; o próprio
driver inicializa o modo longo, o LAPIC, a interrupção MSI-X e a controladora xHCI.

## Como rodar

Todos os comandos partem da raiz do repositório. **Só uma VM por vez** pode ficar com o
controle: desligue a outra antes de cada campanha.

### 1. Preparar o host

```sh
rustup target add x86_64-unknown-none        # alvo do driver bare-metal
```

Permissão para o QEMU repassar o controle (reconecte o cabo depois) e para usar o KVM
(o usuário precisa estar no grupo `kvm`):

```sh
# /etc/udev/rules.d/70-dualsense.rules
SUBSYSTEM=="usb", ATTR{idVendor}=="054c", ATTR{idProduct}=="0ce6", TAG+="uaccess"
```

```sh
sudo udevadm control --reload && sudo udevadm trigger
```

### 2. Bare-metal

```sh
cd baremetal-x86
./rodadas-baremetal.sh 10 50
```

O script compila o driver, e executa 10 rodadas de 50 s, cada uma em uma nova inicialização da
VM. As saídas ficam em `baremetal-x86/resultados-baremetal/`: `rodada-NN.txt` (uma linha
`seq,l_ns,parse_ns` por relatório) e `resumo.txt` (média entre as rodadas). Para uma única
rodada com o resumo na tela: `./iniciar-baremetal.sh`.

### 3. Linux

**Uma vez**, no host, inicie a VM (a imagem do Ubuntu com o kernel 6.18.55 já instalado) e
entre por SSH:

```sh
DISCO=/caminho/ubuntu-24.04.5.qcow2 scripts/vm-linux.sh     # em um terminal
ssh -p 2222 usuario@localhost                                # em outro
```

**Uma vez**, dentro da VM, instale as dependências, congele as versões, compile o `hidctl` e
confirme o ambiente:

```sh
sudo apt install bpftrace stress-ng time python3 build-essential git
sudo systemctl disable --now unattended-upgrades
sudo apt-mark hold linux-image-generic linux-generic
# instale o Rust 1.99.1 (rustup), clone este repositório e, na raiz dele:
cargo build --release -p hid-linux

ls /sys/kernel/btf/vmlinux                       # BTF presente
readlink /sys/bus/hid/devices/*/driver           # termina em hid-playstation
lsusb -t                                         # DualSense na árvore USB
grep xhci /proc/interrupts                       # número da IRQ da xHCI (29 no experimento)
```

**Campanha de latência** (quatro cenários, 10 rodadas cada, embaralhados a cada ciclo):

```sh
sudo IRQ=29 scripts/campanha.sh 10 50
```

| Cenário | Estado | Interrupção da xHCI |
|---|---|---|
| `idle-mesmo` | ocioso | no núcleo 2, o mesmo do `hidctl` |
| `idle-dif` | ocioso | no núcleo 3 |
| `load-mesmo` | `stress-ng --cpu 4` | no núcleo 2 |
| `load-dif` | `stress-ng --cpu 4` | no núcleo 3 |

Em cada rodada, o `bpftrace` registra T1 (`scripts/t1.bt`) e `hidctl bench`, fixado no núcleo 2
com `taskset`, registra T2. As saídas ficam em `resultados-linux/<cenário>/rodada-NN/`, e o
`scripts/analise_latencia.py` imprime, em `resultados-linux/<cenário>/resumo.txt`, o `n`, a
média, a mediana, o P99, o desvio, o mínimo e o máximo de `L` (µs), além de `sem_irq`,
`ambiguo` e `perdidos`, que devem ser zero.

**Uso de CPU** (ensaio separado de 65 s, sistema ocioso, `hidctl` sem núcleo fixo). Em dois
terminais da VM:

```sh
sudo bpftrace scripts/xhci_irq.bt                # Ctrl-C ao final: @chamadas e @ns_total
sudo /usr/bin/time -v target/release/hidctl bench --hidraw /dev/hidraw0 --secs 65 --out /tmp/cpu.csv
```

### 4. Custo do decodificador (Linux)

Sem o controle, na VM Linux (ou em qualquer máquina com Rust):

```sh
cargo bench -p hid-bench --bench decode
```

Mede o tempo por relatório nas etapas `decode` e `pipeline`, com relatórios sintéticos do
DualSense em repouso (`ps5-idle`) e com movimento (`ps5-mixed`).

## Observação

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
