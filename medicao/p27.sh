#!/usr/bin/env bash
# MEDIÇÃO DESCARTÁVEL (NÃO MESCLAR). Roda DENTRO do contêiner archlinux:base, como root.
# Mede o P-27 ponta a ponta com o binário da branch p27: sem `fakeroot` o `checkupdates` sai com 1 e o
# `nodusctl updates` deve cair para `pacman -Qu` (fonte `pacman-qu`, código 0); com `fakeroot` volta
# a usar o `checkupdates`. Condição: contêiner Arch no runner, sem Flatpak. NÃO é o PC do dono.
set -u
falhas=0
sec() { printf '\n===== %s =====\n' "$*"; }
conferir() { # $1 rótulo, $2 esperado, $3 obtido
  if [ "$2" = "$3" ]; then echo "OK   $1 = $3"; else echo "FALHA $1: esperado '$2', obtido '$3'"; falhas=$((falhas + 1)); fi
}

printf 'Server = https://geo.mirror.pkgbuild.com/$repo/os/$arch\n' >/etc/pacman.d/mirrorlist
sec "0. Preparo (pacman-contrib SEM fakeroot)"
pacman -Syu --noconfirm pacman-contrib jq 2>&1 | tail -2
echo "exit_preparo=${PIPESTATUS[0]}"
which checkupdates; which fakeroot || echo "fakeroot: ausente (de propósito)"
useradd -m tester

# Versão falsa de sed e grep no banco local: há atualização pendente de verdade.
for pacote in sed grep; do
  dir=$(ls -d /var/lib/pacman/local/${pacote}-[0-9]* | head -1)
  mv "$dir" "/var/lib/pacman/local/${pacote}-0.0.1-1"
  sed -i "/^%VERSION%$/{n;s/.*/0.0.1-1/}" "/var/lib/pacman/local/${pacote}-0.0.1-1/desc"
done
rodar() { setpriv --reuid=tester --regid=tester --init-groups --reset-env "$@"; }

sec "S0. o checkupdates sozinho, sem fakeroot (premissa do P-27)"
rodar checkupdates; cu=$?
echo "exit_checkupdates=$cu"
conferir "checkupdates sem fakeroot sai com" 1 "$cu"

sec "S1. nodusctl updates --json, sem fakeroot"
rodar nodusctl updates --json >/tmp/s1.json 2>/tmp/s1.err; cod=$?
echo "exit_nodusctl=$cod"; cat /tmp/s1.err
jq -c '{pacman_source, n: (.pacman|length), nomes: [.pacman[].name]}' /tmp/s1.json
conferir "S1 código de saída" 0 "$cod"
conferir "S1 pacman_source" pacman-qu "$(jq -r .pacman_source /tmp/s1.json)"
conferir "S1 lista tem sed e grep" true "$(jq '[.pacman[].name] | (index("sed") != null and index("grep") != null)' /tmp/s1.json)"

sec "S2. nodusctl updates (texto), sem fakeroot"
rodar nodusctl updates 2>&1 | head -8
conferir "S2 cabeçalho com o aviso novo" 1 "$(rodar nodusctl updates 2>&1 | grep -c 'Pacman ([0-9]*) \[pode estar desatualizado: `checkupdates` indisponível ou com erro, usei `pacman -Qu`\]:')"

sec "S3. com fakeroot instalado"
pacman -S --noconfirm fakeroot 2>&1 | tail -1
rodar nodusctl updates --json >/tmp/s3.json 2>/tmp/s3.err; cod=$?
echo "exit_nodusctl=$cod"; cat /tmp/s3.err
jq -c '{pacman_source, n: (.pacman|length)}' /tmp/s3.json
conferir "S3 código de saída" 0 "$cod"
conferir "S3 pacman_source" checkupdates "$(jq -r .pacman_source /tmp/s3.json)"

sec "fim"
echo "conferencias_que_falharam=$falhas"
[ "$falhas" -eq 0 ]
