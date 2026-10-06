#!/usr/bin/env bash
# Roda a simulação bare-metal de ponta a ponta e imprime o relatório de latência / uso de CPU.
#
# O que este script faz, em ordem:
#   1. compila o `hidctl` (ferramenta do Linux);
#   2. gera os arquivos de teste determinísticos em fixtures/ (o firmware os embute);
#   3. compila o firmware RISC-V (crates/hid-baremetal);
#   4. executa o firmware no QEMU e guarda a saída da porta serial;
#   5. chama `hidctl sim-report`, que analisa a saída e confere se o resultado do
#      bare-metal é idêntico ao do Linux.
#
# Uso:   scripts/sim.sh [opções do `hidctl sim-report`]
# Exemplos:
#   scripts/sim.sh --clock 100 --cpi 1.3
#   QEMU=/caminho/para/qemu-system-riscv32 scripts/sim.sh
#
# Requer o `qemu-system-riscv32` (no Arch: sudo pacman -S qemu-system-riscv).

# -e: para no primeiro erro; -u: erro se usar variável não definida; pipefail: falha em pipes.
set -euo pipefail
# Vai para a raiz do projeto, não importa de onde o script foi chamado.
cd "$(dirname "$0")/.."

# Usa o QEMU do PATH, a menos que a variável QEMU aponte para outro.
QEMU="${QEMU:-$(command -v qemu-system-riscv32 || true)}"
if [[ -z "$QEMU" ]]; then
    echo "qemu-system-riscv32 not found. Install it (Arch: sudo pacman -S qemu-system-riscv) or set QEMU=..." >&2
    exit 1
fi

cargo build --release -p hid-linux --quiet
HIDCTL=target/release/hidctl
[[ -f fixtures/ps4-mixed.bin ]] || $HIDCTL fixtures fixtures >/dev/null
# Os arquivos são determinísticos: sempre regeneramos para o firmware e o Linux concordarem.
$HIDCTL fixtures fixtures >/dev/null

(cd crates/hid-baremetal && cargo build --release --quiet)
ELF=crates/hid-baremetal/target/riscv32imac-unknown-none-elf/release/hid-baremetal

# Arquivo temporário com a saída da simulação (apagado ao terminar).
OUT="$(mktemp)"; trap 'rm -f "$OUT"' EXIT
# O firmware encerra o QEMU com um código de saída especial; `|| true` evita que isso aborte o script.
"$QEMU" -machine virt -cpu rv32 -smp 1 -m 32M -bios none -nographic -serial stdio -monitor none \
    -icount shift=0,align=off,sleep=off -kernel "$ELF" 2>/dev/null | tee "$OUT" >/dev/null || true
$HIDCTL sim-report "$OUT" "$@"
