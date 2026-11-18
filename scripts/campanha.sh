#!/usr/bin/env bash
# Campanha de latência no Linux (artigo, seção 4.3.3). Rode DENTRO da VM Linux, como root,
# com o DualSense ligado (hidraw) e `hidctl` compilado (cargo build --release -p hid-linux).
#
# Quatro cenários: idle-mesmo, idle-dif, load-mesmo, load-dif. O hidctl fica no núcleo 2;
# a interrupção da xHCI vai para o núcleo 2 ("mesmo") ou 3 ("dif"). "load" = stress-ng --cpu 4.
# As rodadas são intercaladas, com os cenários embaralhados a cada ciclo.
#
# Uso: sudo scripts/campanha.sh [RODADAS=10] [SECS=50]
# Variáveis: IRQ=29 (veja /proc/interrupts), HIDRAW=/dev/hidraw0, AQUEC=5, OUT=resultados-linux
# Saída: $OUT/<cenario>/rodada-NN/{t1.txt,hid.csv,bench.txt,irq-antes.txt,irq-depois.txt}
#        e $OUT/<cenario>/resumo.txt
set -euo pipefail
cd "$(dirname "$0")/.."
N=${1:-10}
SECS=${2:-50}
IRQ=${IRQ:-29}
HIDRAW=${HIDRAW:-/dev/hidraw0}
OUT=${OUT:-resultados-linux}
HIDCTL=target/release/hidctl

declare -A MASCARA=([idle-mesmo]=4 [idle-dif]=8 [load-mesmo]=4 [load-dif]=8)  # hex: cpu2=4, cpu3=8

for i in $(seq -w 1 "$N"); do
    for sc in $(shuf -e idle-mesmo idle-dif load-mesmo load-dif); do
        d="$OUT/$sc/rodada-$i"
        mkdir -p "$d"
        echo "== rodada $i/$N: $sc =="
        echo "${MASCARA[$sc]}" > "/proc/irq/$IRQ/smp_affinity"
        carga=
        if [[ $sc == load-* ]]; then stress-ng --cpu 4 >/dev/null 2>&1 & carga=$!; fi
        bpftrace scripts/t1.bt "$IRQ" > "$d/t1.txt" & bt=$!
        sleep 3                                       # tempo para a sonda ser carregada
        grep "^ *$IRQ:" /proc/interrupts > "$d/irq-antes.txt"
        taskset -c 2 "$HIDCTL" bench --hidraw "$HIDRAW" --secs "$SECS" --out "$d/hid.csv" | tee "$d/bench.txt"
        grep "^ *$IRQ:" /proc/interrupts > "$d/irq-depois.txt"
        kill -INT "$bt"; wait "$bt" || true
        [[ -n $carga ]] && { kill "$carga"; wait "$carga" 2>/dev/null || true; }
    done
done

for sc in idle-mesmo idle-dif load-mesmo load-dif; do
    scripts/analise_latencia.py --aquec "${AQUEC:-5}" "$OUT/$sc"/rodada-* | tee "$OUT/$sc/resumo.txt"
done
