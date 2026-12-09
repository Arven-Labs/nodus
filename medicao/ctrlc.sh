#!/usr/bin/env bash
# MEDIÇÃO DESCARTÁVEL (NÃO MESCLAR). Roda DENTRO do contêiner archlinux:base, como root.
# Mede o que o P-26 (limite (c)) deixou aberto depois da Sessão 100: o ^C no prompt de SENHA do sudo
# e um 2º ^C com o pacman numa transação (hook pós-transação falso e lento), com e sem o nodusctl.
# O ^C é o byte 0x03 escrito pelo `expect` no pty; a disciplina de linha o vira SIGINT, como no teclado.
# Condição: contêiner Arch no runner do GitHub, sudo COM senha, sem Flatpak. NÃO é o PC do dono.
set -u
falhas=0
sec() { printf '\n===== %s =====\n' "$*"; }

printf 'Server = https://geo.mirror.pkgbuild.com/$repo/os/$arch\n' >/etc/pacman.d/mirrorlist
sec "0. Preparo"
pacman -Syu --noconfirm sudo pacman-contrib fakeroot expect procps-ng 2>&1 | tail -2
echo "exit_preparo=${PIPESTATUS[0]}"
sudo -V | head -1
which chpasswd setpriv
useradd -m tester
echo 'tester:senha-teste' | chpasswd || { echo "chpasswd falhou"; exit 9; }
printf 'tester ALL=(ALL) ALL\n' >/etc/sudoers.d/tester
chmod 440 /etc/sudoers.d/tester
mkdir -p /etc/pacman.d/hooks
cat >/etc/pacman.d/hooks/lento.hook <<'EOF'
[Trigger]
Operation = Upgrade
Type = Package
Target = *

[Action]
Description = hook falso e lento da medição
When = PostTransaction
Exec = /bin/sh -c 'touch /tmp/hook-iniciou; sleep 20'
EOF

# Atualização pendente de verdade: versão falsa de sed e grep no banco local (só metadado).
# Roda antes de CADA cenário: um cenário que confirma o `Y` atualiza de verdade e o seguinte
# acharia "there is nothing to do" (visto na 1ª rodada, C7).
falsificar() {
  for pacote in sed grep; do
    dir=$(ls -d /var/lib/pacman/local/${pacote}-[0-9]* | head -1)
    [ "$dir" = "/var/lib/pacman/local/${pacote}-0.0.1-1" ] || mv "$dir" "/var/lib/pacman/local/${pacote}-0.0.1-1"
    sed -i "/^%VERSION%$/{n;s/.*/0.0.1-1/}" "/var/lib/pacman/local/${pacote}-0.0.1-1/desc"
  done
}
falsificar
setpriv --reuid=tester --regid=tester --init-groups --reset-env nodusctl updates --json | head -c 300; echo

SEM_NODUS="setpriv --reuid=tester --regid=tester --init-groups --reset-env sudo pacman -Syu"
COM_NODUS="setpriv --reuid=tester --regid=tester --init-groups --reset-env nodusctl updates apply"
P1='Executar\? \[s/N\]'

# $1 rótulo; $2 comando; $3 prompt do nodus (vazio se não houver); $4 ponto; $5 nº de ^C; $6 intervalo.
cenario() {
  sec "$1"
  echo "comando: $2"
  rm -f /tmp/hook-iniciou
  falsificar
  CMD="$2" PRIMEIRO="$3" PONTO="$4" N="$5" GAP="$6" expect -f /ctrlc.exp 2>&1 | tr -d '\r' | cat -v | sed 's/\^\[\]3008;[^\\]*\^\[\\//g'
  local st=${PIPESTATUS[0]}
  echo "exit_expect=$st"
  [ "$st" -eq 0 ] || { echo "CENÁRIO NÃO CHEGOU AO PONTO MEDIDO"; falhas=$((falhas + 1)); }
  pkill -x sleep 2>/dev/null; rm -f /var/lib/pacman/db.lck
}

cenario "C0. controle: updates apply, s, senha certa, n no [Y/n]" "$COM_NODUS" "$P1" controle 0 0
cenario "C4. updates apply: s, ^C no prompt de senha do sudo" "$COM_NODUS" "$P1" senha 1 0
cenario "C5. SEM nodus: sudo pacman -Syu, ^C no prompt de senha (linha de base)" "$SEM_NODUS" '' senha 1 0
cenario "C6. updates apply: s, senha, Y, hook lento rodando, 2 ^C (1 s)" "$COM_NODUS" "$P1" hook 2 1
cenario "C7. SEM nodus: sudo pacman -Syu, senha, Y, hook lento, 2 ^C (1 s)" "$SEM_NODUS" '' hook 2 1
# Na rodada 2 o 1º ^C interrompeu só o `sleep` do hook; o pacman seguiu, terminou e o nodus saiu antes
# do 2º ^C. Então C6 e C7 NÃO testam o 2º ^C com o pacman ainda em transação. Os cenários abaixo usam
# um hook que ignora SIGINT (o `sleep` herda o "ignorado"), para o pacman continuar na transação.
rm -f /etc/pacman.d/hooks/lento.hook
cat >/etc/pacman.d/hooks/surdo.hook <<'EOF'
[Trigger]
Operation = Upgrade
Type = Package
Target = *

[Action]
Description = hook falso, lento e que ignora SIGINT
When = PostTransaction
Exec = /bin/sh -c 'trap "" INT; touch /tmp/hook-iniciou; sleep 20'
EOF
cenario "C8. updates apply: s, senha, Y, hook que ignora SIGINT, 2 ^C (1 s)" "$COM_NODUS" "$P1" hook 2 1
cenario "C9. SEM nodus: sudo pacman -Syu, senha, Y, hook que ignora SIGINT, 2 ^C (1 s)" "$SEM_NODUS" '' hook 2 1
sec "fim"
echo "cenarios_que_nao_mediram=$falhas"
[ "$falhas" -eq 0 ]
