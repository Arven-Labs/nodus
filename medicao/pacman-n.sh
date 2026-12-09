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

printf 'Server = https://geo.mirror.pkgbuild.com/$repo/os/$arch\n' >/etc/pacman.d/mirrorlist

# Upgrade completo e as ferramentas (a rodada anterior tentou o archive.archlinux.org e estourou
# "Operation too slow"; não se usa mais).
sec "0a. Upgrade completo e ferramentas"
pacman -Syu --noconfirm sudo pacman-contrib util-linux 2>&1 | tail -3
echo "exit_ferramentas=${PIPESTATUS[0]}"

# Cria atualização pendente de verdade: rebaixa no banco LOCAL a versão de dois pacotes (nome do
# diretório e %VERSION% do desc). O mirror volta a oferecer a versão real. Só metadado, nenhum arquivo
# do pacote muda; `n` no pacman não instala nada de qualquer jeito.
sec "0a2. Versão falsa no banco local"
for pacote in sed grep; do
  dir=$(ls -d /var/lib/pacman/local/${pacote}-[0-9]* | head -1)
  versao=$(pacman -Q "$pacote" | cut -d' ' -f2)
  mv "$dir" "/var/lib/pacman/local/${pacote}-0.0.1-1"
  sed -i "/^%VERSION%$/{n;s/.*/0.0.1-1/}" "/var/lib/pacman/local/${pacote}-0.0.1-1/desc"
  echo "$pacote: $versao -> $(pacman -Q "$pacote")"
done

useradd -m tester
printf 'tester ALL=(ALL) NOPASSWD: ALL\n' >/etc/sudoers.d/tester
chmod 440 /etc/sudoers.d/tester

sec "0a3. checkupdates como usuário comum (diagnóstico; 0 = há, 2 = nenhuma, outro = erro)"
su tester -c 'checkupdates' 2>&1 | head -8
cu=${PIPESTATUS[0]}
echo "exit_checkupdates=$cu"
if [ "$cu" -ne 0 ] && [ "$cu" -ne 2 ]; then
  # O nodus cai para `pacman -Qu` quando o `checkupdates` NÃO EXISTE; aqui ele existe e falha, então
  # tira-se do PATH só para a medição seguir. Condição declarada no registro: fonte `pacman -Qu`.
  mv /usr/bin/checkupdates /usr/bin/checkupdates.off
  echo "FALLBACK: checkupdates removido do PATH; o plano vem de pacman -Qu"
fi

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
