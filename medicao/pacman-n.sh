#!/usr/bin/env bash
# MEDIÇÃO DESCARTÁVEL (NÃO MESCLAR). Roda DENTRO do contêiner archlinux:base, como root.
# Mede o que o ADR 0037 deixou sem medição: o que o `sudo pacman -Syu` faz quando a resposta ao
# `[Y/n]` é `n`, e o que o `nodusctl updates apply` mostra e devolve nesse caso.
# Condição: contêiner Arch no runner do GitHub, sem Flatpak, sudo com NOPASSWD. NÃO é o PC do dono.
set -u

sec() { printf '\n===== %s =====\n' "$*"; }

sec "0. Preparo: versões e usuário"
pacman --version | sed -n '2p'
date -u +%FT%TZ

# Volta o banco e os pacotes para um mês atrás (archive.archlinux.org), para que haja atualização
# pendente de verdade. Falhar aqui não aborta: o S2 diz "Nada a atualizar" e o log mostra.
ARQUIVO_DATA="${ARQUIVO_DATA:-2026/11/01}"
sec "0a. Downgrade para $ARQUIVO_DATA"
printf 'Server = https://archive.archlinux.org/repos/%s/$repo/os/$arch\n' "$ARQUIVO_DATA" >/etc/pacman.d/mirrorlist
pacman -Syyuu --noconfirm 2>&1 | tail -5
echo "exit_downgrade=${PIPESTATUS[0]}"
pacman -S --noconfirm --needed sudo pacman-contrib util-linux 2>&1 | tail -3
echo "exit_ferramentas=${PIPESTATUS[0]}"

# Mirror atual: o `-Sy` do `-Syu` e o `checkupdates` passam a ver o estado de hoje.
printf 'Server = https://geo.mirror.pkgbuild.com/$repo/os/$arch\n' >/etc/pacman.d/mirrorlist

useradd -m tester
printf 'tester ALL=(ALL) NOPASSWD: ALL\n' >/etc/sudoers.d/tester
chmod 440 /etc/sudoers.d/tester

sec "0b. Atualizações pendentes segundo o nodusctl (JSON, só o resumo)"
su tester -c 'nodusctl updates --json' >/tmp/plano.json 2>/tmp/plano.err
echo "exit_plano=$?"
head -c 600 /tmp/plano.json; echo
cat /tmp/plano.err

# Roda um comando num pseudo-terminal, alimentando a entrada aos poucos (o que vier antes de o
# programa perguntar fica no buffer do pty). Imprime a saída e o código de saída.
# $1 = rótulo; $2 = comando; $3... = pares "segundos:texto" (printf %b).
pty() {
  local rotulo="$1" cmd="$2"; shift 2
  local alimento=""
  for passo in "$@"; do
    alimento+="sleep ${passo%%:*}; printf '%b' '${passo#*:}'; "
  done
  alimento+="sleep 30"
  sec "$rotulo"
  echo "comando: $cmd"
  ( eval "$alimento" ) | timeout 400 script -qec "$cmd" /tmp/pty.out >/dev/null
  local codigo=$?
  # tira o \r do pty para o log ficar legível
  tr -d '\r' </tmp/pty.out | cat -v | tail -60
  echo "exit=$codigo"
}

# S1: pacman sozinho, resposta n. A base do ADR 0037, decisão 5.
pty "S1. sudo pacman -Syu, resposta n" "su tester -c 'sudo pacman -Syu'" "5:n\\n" "20:n\\n"
echo "--- depois do S1: pacotes com atualização (pacman -Qu, sem sincronizar):"
pacman -Qu | wc -l

# S2: nodusctl updates apply; s no nodus, n no pacman.
pty "S2. nodusctl updates apply, s e depois n" "su tester -c 'nodusctl updates apply'" "5:s\\n" "40:n\\n" "20:n\\n"

# S3: s no nodus e Ctrl-C (byte 0x03) no prompt do pacman: o ^C chega como sinal ou como byte?
pty "S3. nodusctl updates apply, s e depois Ctrl-C no prompt do pacman" "su tester -c 'nodusctl updates apply'" "5:s\\n" "40:\\003" "20:\\003"

sec "S4. secure path e use_pty do sudo (contêiner, não o PC do dono)"
sudo -V | grep -iE "secure path|^Sudo version" || true
sudo -V | grep -i "pty" || true
sudo -l -U tester 2>&1 | head -5 || true

sec "fim"
