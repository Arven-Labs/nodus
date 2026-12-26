# nodus

Plataforma open source e extensível para conhecer, configurar, padronizar, monitorar e administrar computadores, servidores, VPS, ambientes de desenvolvimento e aplicações em um único lugar. Local-first, self-hostable e independente de fabricante.

**Status:** em desenvolvimento; primeira versão `v0.1.0` (tag assinada, só código-fonte). Só Arch Linux. Há uma CLI em Rust (`nodusctl`) e, na `main`, uma interface gráfica ([`desktop/`](desktop/README.md)).

## Comandos

### Na versão `v0.1.0`

- `nodusctl inventory`: sistema, hardware e pacotes (pacman e Flatpak), com `--json`.
- `nodusctl updates`: atualizações pendentes (pacman e Flatpak).
- `nodusctl repos [pasta]`: estado dos repositórios Git da pasta, lendo só refs. Sem pasta, usa o workspace (variável `NODUS_WORKSPACE` ou detecção; a origem sai em stderr).
- `nodusctl workspace [pasta]`: mostra qual é a pasta de workspace (argumento, depois a variável `NODUS_WORKSPACE`, depois a pasta gravada, depois a detecção entre pastas conhecidas sob o `$HOME`, a com mais repositórios Git); só lê. `nodusctl workspace set <pasta>` grava a escolha em `~/.config/nodus/config.toml` e `nodusctl workspace unset` a esquece.
- `nodusctl preset suggest <arquivo>`: lista o que está instalado de propósito nesta máquina e fora do preset, com o trecho para colar nele (só relatório, não escreve em arquivo). Esconde o que você mandou ignorar e conta quantos são; `--all` mostra tudo.
- `nodusctl preset adopt <arquivo>`: pergunta item a item (`s`/`N`/`i`/`q`, só em terminal) se o que está fora do preset entra nele e acrescenta o que você adotar, sem mexer no resto do arquivo (comentários e formatação ficam); `i` ignora o item para sempre (fica em `~/.config/nodus/config.toml`); não instala nada.
- `nodusctl preset ignored` e `nodusctl preset unignore <nome>...`: lista o que você mandou ignorar e desfaz.
- `nodusctl preset init | plan | apply`: descrever os pacotes desejados em TOML, ver o que falta e instalar o que falta, com uma confirmação por passo: pacotes do pacman (`sudo pacman -S`) e depois apps Flatpak (`flatpak install --user`, remote `flathub`).
- `nodusctl dotfiles`: estado dos dotfiles de uma lista curada, só leitura. `nodusctl dotfiles adopt <caminho>` copia um arquivo do `$HOME` para a pasta-fonte (`dotfiles_dir` no `config.toml`) e deixa um symlink no lugar; `nodusctl dotfiles link <caminho>` cria o symlink de um arquivo que já está lá (máquina nova). Os dois mostram o plano, pedem confirmação e nunca sobrescrevem.
- `nodusctl history` e `nodusctl history undo <n>`: listar o que o nodus executou (no `apply`, o que foi pedido, não as dependências que vieram junto) e desfazer uma instalação do pacman, uma adoção ou uma ligação de dotfile, com confirmação.

### Só na `main`, ainda sem versão assinada

- `nodusctl updates apply`: atualiza o sistema (`sudo pacman -Syu` e `flatpak update`), com plano e uma confirmação por passo. Fica no histórico e não se desfaz pelo nodus.
- `nodusctl health`: serviços systemd falhos, reinicialização pendente, pacotes órfãos e arquivos `.pacnew`/`.pacsave`. Só relata, não corrige.
- `nodusctl snapshot [--name <rótulo>]`: grava o que a máquina tem em `<dotfiles_dir>/.nodus/snapshots/<rótulo>.json`, para você versionar (o nodus não faz o commit).
- `nodusctl compare <a> <b>` ou `nodusctl compare --all`: o que só existe em cada máquina, a partir dos snapshots.
- `nodusctl preset status <arquivo> [rótulo...]`: por máquina, o que do preset falta e o que sobra.
- Exceções por máquina no preset (`[machines.<rótulo>]`), com `--machine <rótulo>` em `preset plan`, `apply`, `suggest` e `adopt`; e `preset apply --skip-flatpak`.
- `nodusctl dotfiles link --all` (liga em lote) e `nodusctl dotfiles dir set <pasta>` (grava a pasta-fonte).
- `nodusctl repos sync [pasta] [--only NOME]`: faz `fetch` e, depois de um plano e uma confirmação, avança com `git merge --ff-only` os repositórios que só estão atrás. Não tem desfazer.
- `nodusctl history undo <n>` também desfaz uma instalação de Flatpak.

A distribuição é só por código-fonte, com tag assinada (ver "Instalar" e "Verificar uma versão" abaixo e o [ADR 0010](project/adr/0010-distribuicao-e-integridade.md)); não há binário, pacote no AUR nem crates.io. A [spec inicial](project/SPEC.md) ainda usa o nome provisório "Universal". Escopo e fases em [`project/OVERVIEW.md`](project/OVERVIEW.md) e [`project/MVP.md`](project/MVP.md).

## Documentação

- [`project/INDEX.md`](project/INDEX.md): ponto de entrada.
- [`project/SPEC.md`](project/SPEC.md): visão de produto e especificação inicial.
- [`project/adr/`](project/adr/): registros de decisão de arquitetura.

## Instalar

Só Arch Linux, a partir do código-fonte (precisa de Rust). Verifique a tag antes (próxima seção), depois:

```bash
cargo install --locked --git https://github.com/Arven-Labs/nodus --tag v0.1.0 nodus-cli
nodusctl --version   # nodusctl 0.1.0
```

Isso instala só os comandos da seção "Na versão `v0.1.0`". A `main` também se identifica como `0.1.0`, então o `--version` não distingue as duas; o que o binário instalado tem aparece no `--help` de cada comando (`nodusctl --help`, `nodusctl repos --help`).

O binário se chama `nodusctl` (ADR 0013). `--locked` compila exatamente as dependências que passaram no CI e no `cargo-deny`. O `cargo install` **não** verifica a assinatura da tag: a verificação é o passo da seção seguinte. Medido em 2026-11-17 num container Arch limpo (`project/spikes/tag-limpa/verificar.sh`).

## Verificar uma versão

Toda versão é uma tag Git assinada com esta chave SSH (ADR 0010):

```
ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIC+jfuZXrHU6jIjb/FBOqbfPtC8nK61IBVv0cEoY4EtX nodus tag signing
SHA256:KNurUVWF0KhmHv42A3OYw6spZenOE0DrQCZ0jjNFnxI
```

Confira a chave também por um segundo canal, que não é este README: `https://api.github.com/users/masterlxz/ssh_signing_keys`.

```bash
echo "nodus $(cut -d' ' -f1,2 <<'EOF'
ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIC+jfuZXrHU6jIjb/FBOqbfPtC8nK61IBVv0cEoY4EtX
EOF
)" > allowed_signers
git -c gpg.format=ssh -c gpg.ssh.allowedSignersFile=allowed_signers tag -v <tag>
echo $?   # 0 = confiável
```

Vale o **código de saída**, não o texto: se a chave não estiver no `allowed_signers`, o git ainda imprime `Good "git" signature` (a assinatura confere) e sai com 1 (`No principal matched`).

## Licença

[MIT](LICENSE).
