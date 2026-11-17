#!/usr/bin/env bash
# Campanha bare-metal: N rodadas, cada uma num boot novo, como o scripts/campanha.sh do Linux.
# Uso: ./rodadas-baremetal.sh [RODADAS=10] [SECS=50]
# Saída: resultados-baremetal/rodada-NN.txt (com CSV) e resultados-baremetal/resumo.txt
set -euo pipefail
cd "$(dirname "$0")"
N=${1:-10}
SECS=${2:-50}
OUT=resultados-baremetal
mkdir -p "$OUT"
SO_COMPILAR=1 ./iniciar-baremetal.sh

for i in $(seq -w 1 "$N"); do
    echo "== rodada $i/$N =="
    SECS=$SECS CSV=1 ./iniciar-baremetal.sh > "$OUT/rodada-$i.txt" 2>&1 || {
        echo "rodada $i falhou, veja $OUT/rodada-$i.txt"; exit 1; }
    grep '^RESUMO' "$OUT/rodada-$i.txt"
done

# Média entre rodadas de cada campo do RESUMO.
grep -h '^RESUMO' "$OUT"/rodada-*.txt | awk '
{ for (i = 2; i <= NF; i++) { split($i, kv, "="); soma[kv[1]] += kv[2]; ordem[i] = kv[1] } n++ }
END {
    printf "rodadas=%d", n
    for (i = 2; i in ordem; i++) printf " %s=%.4f", ordem[i], soma[ordem[i]] / n
    printf "\n"
}' | tee "$OUT/resumo.txt"
