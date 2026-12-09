#!/usr/bin/env bash
# MEDIÇÃO DESCARTÁVEL (NÃO MESCLAR). Roda DENTRO do contêiner archlinux:base, como root.
# Mede o que o P-26 (limite (c)) deixou aberto: o que acontece com um Ctrl-C no prompt `[Y/n]` do
# pacman, com o nodusctl (guarda de sinais, process::run_interactive) e sem ele.
# O `^C` é enviado pelo `expect`, que escreve o byte 0x03 no mestre do pty: a disciplina de linha do
# pty o transforma em SIGINT para o grupo de processos em primeiro plano, como no teclado.
# Condição: contêiner Arch no runner do GitHub, sem Flatpak, sudo NOPASSWD. NÃO é o PC do dono.
set -u
sec() { printf '\n===== %s =====\n' "$*"; }

printf 'Server = https://geo.mirror.pkgbuild.com/$repo/os/$arch\n' >/etc/pacman.d/mirrorlist
sec "0. Preparo"
pacman -Syu --noconfirm sudo pacman-contrib fakeroot expect procps-ng 2>&1 | tail -2
echo "exit_preparo=${PIPESTATUS[0]}"
sudo -V | head -1
useradd -m tester
printf 'tester ALL=(ALL) NOPASSWD: ALL\n' >/etc/sudoers.d/tester
chmod 440 /etc/sudoers.d/tester

# Atualização pendente de verdade: versão falsa de sed e grep no banco local (só metadado).
for pacote in sed grep; do
  dir=$(ls -d /var/lib/pacman/local/${pacote}-[0-9]* | head -1)
  mv "$dir" "/var/lib/pacman/local/${pacote}-0.0.1-1"
  sed -i "/^%VERSION%$/{n;s/.*/0.0.1-1/}" "/var/lib/pacman/local/${pacote}-0.0.1-1/desc"
done
su tester -c 'nodusctl updates --json' | head -c 300; echo

# $1 = rótulo; $2 = comando; $3 = padrão do 1º prompt (enviado "s"), vazio se não houver;
# $4 = quantos ^C enviar; $5 = segundos entre eles.
cenario() {
  local rotulo="$1" cmd="$2" primeiro="$3" n="$4" gap="$5"
  sec "$rotulo"
  echo "comando: $cmd"
  CMD="$cmd" PRIMEIRO="$primeiro" N="$n" GAP="$gap" expect -f /ctrlc.exp 2>&1 | tr -d '\r' | cat -v | sed 's/\^\[\]3008;[^\\]*\^\[\\//g'
}

cenario "C1. nodusctl updates apply: s, depois 1 Ctrl-C no [Y/n] do pacman" \
  "setpriv --reuid=tester --regid=tester --init-groups --reset-env nodusctl updates apply" 'Executar\? \[s/N\]' 1 0
cenario "C2. nodusctl updates apply: s, depois 2 Ctrl-C (intervalo 1 s)" \
  "setpriv --reuid=tester --regid=tester --init-groups --reset-env nodusctl updates apply" 'Executar\? \[s/N\]' 2 1
cenario "C3. SEM nodusctl: sudo pacman -Syu, 1 Ctrl-C no [Y/n] (linha de base)" \
  "setpriv --reuid=tester --regid=tester --init-groups --reset-env sudo pacman -Syu" '' 1 0
sec "fim"
