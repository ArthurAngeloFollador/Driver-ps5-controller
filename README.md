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

**Hardware** (o mesmo para os dois ambientes):

| Componente | Especificação |
|---|---|
| CPU | Intel Core i7-13620H (13ª geração) |
| RAM | 16 GB DDR5 5600 MHz |
| Controladora USB | Intel Alder Lake PCH USB 3.2 xHCI |
| Controle | Sony DualSense (`054c:0ce6`), cabo USB para USB-C |

**Computador físico (host):** Linux com KVM (`/dev/kvm`), QEMU (`qemu-system-x86_64`),
`objcopy` (binutils) e Rust 1.99.1 via [rustup](https://rustup.rs).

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

O repositório também contém decodificadores e dados de teste para outros controles (PS4 e
Xbox), a simulação RISC-V (`crates/hid-baremetal`, `scripts/sim.sh`) e outros subcomandos do
`hidctl`. Eles servem apenas para testes e **não foram levados em consideração no trabalho**,
cujos resultados vêm exclusivamente do controle DualSense (PS5) pelo procedimento acima.
