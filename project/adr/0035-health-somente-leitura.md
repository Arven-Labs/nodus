# 0035: `nodusctl health`, relatório de saúde só de leitura

**Data:** 2026-12-01
**Estado:** decidido e implementado (PRs #364, núcleo, e #383, CLI; Sessão 83). Medido num Arch real (systemd 262) na etapa 0; o comando pela CLI **ainda não foi rodado no PC do dono** (ver Lacunas). Segue a SPEC §6.2 ("serviços e inicialização") e §6.7 ("necessidade de reinicialização") e o molde de `updates`.

## Contexto
O nodus lista inventário, atualizações, repositórios, dotfiles e preset, mas não diz se a máquina precisa de atenção: um serviço systemd que falhou, um kernel que foi atualizado e ainda não reiniciou, dependências que ninguém mais exige. Pelo `grep` em `crates/` (2026-12-01) nada disso existia (`systemctl`, `pacnew` e reinicialização não apareciam).

## Decisão (escolhas do dono em plan mode, 2026-12-01, mais o que a implementação fixou)
1. **Comando `nodusctl health [--json]`**, só leitura, sem rede, sem root, sem escrita. **Sempre sai com 0** quando o nodus funcionou: o código de saída diz se o nodus funcionou, não se a máquina está saudável (quem precisa de script lê o `--json`). Não aceita `--fix`, `--fetch` nem argumento.
2. **Três verificações:**
   - **Serviços falhos:** `systemctl --failed --plain --no-legend --no-pager`, colunas `unit load active sub descrição`. Só o **nome e o estado (`sub`)** entram no resultado; a descrição é texto livre do arquivo da unidade e é **ignorada**. Nome da unidade: ASCII com ponto obrigatório e o alfabeto `[A-Za-z0-9:_.\@-]`; estado: `[a-z-]`. Fora disso, a leitura recusa a saída inteira. `systemctl` ausente vira `None` ("sem systemd"); qualquer outra falha do `systemctl` é erro, **não** "nenhuma unidade".
   - **Reinicialização pendente:** o kernel em uso (`/proc/sys/kernel/osrelease`) **não tem** a pasta `/usr/lib/modules/<uname -r>`. Três estados: `NotNeeded` (pasta presente), `Needed { running, installed }` (ausente; `installed` ordenado) e `Unknown` (sem pastas legíveis, ou nome do kernel fora de `[A-Za-z0-9._+-]`). A comparação é pelo nome **exato**, não por prefixo.
   - **Pacotes órfãos:** `pacman -Qdtq`, um nome por linha, validado com a mesma regra de nome de pacote do preset. O comando sai com **código 1 e saída vazia** quando não há órfão, e isso é "nenhum órfão" (`run_or_empty`); outro código é erro.
3. **E/S de arquivo na CLI, decisão no núcleo.** A CLI lê `/proc` e lista `/usr/lib/modules` (`module_dir_names`: só pastas reais; arquivo, symlink e nome fora de UTF-8 ficam de fora; pasta ausente dá lista vazia) e passa texto ao núcleo, que fica puro e testável com um runner falso (mesmo padrão de `collect` do inventário).
4. **O texto diz o que faz o achado sumir, e o nodus não executa nada:** reiniciar; `systemctl status <unidade>` e `systemctl reset-failed <unidade>`; `pacman -Qi <pacote>` ("talvez você ainda as queira"; **não recomenda remover**).
5. **Defesa em profundidade contra controle no terminal** (lição do P-24): o núcleo valida o que lê, e o `render_health` passa tudo por `plain` (controle vira `?`), de modo que uma saída hostil de `systemctl` ou um nome de pasta estranho não chega ao terminal.

## Alternativas
- **Comparar `uname -r` com `pacman -Q linux`:** descartada. Os formatos diferem (medido: `7.3.5-arch1-1` contra `7.3.6.arch1-2`, ponto no lugar do hífen) e variantes (`linux-lts`, `linux-zen`, kernel próprio) quebrariam o parser. A pasta de módulos não depende do nome do pacote. Observado nesta máquina: depois da atualização só existe a pasta da versão nova (`7.3.6-arch1-2`) e a do kernel em uso (`7.3.5-arch1-1`) sumiu; que o pacote do kernel a apaga ao atualizar é o que essa observação indica (visto em um caso), não medi com outro kernel.
- **`systemctl --output=json`:** funciona na versão medida (262) e daria objetos prontos, mas amarra a uma versão mínima do systemd que **não medi**; o formato com `--plain` tem 4 colunas fixas e basta.
- **`health --fix` ou executar o `reset-failed`/`pacman -Rns`:** descartada. É escrita no sistema (AGENTS.md §4); pede ADR e plan mode próprios.
- **Código de saída diferente de zero com achados:** descartada. Nenhum outro subcomando mistura "o nodus falhou" com "a máquina tem problema".
- **`pacman -Qdtt` (também ignora dependências opcionais):** não adotada; **a diferença com órfãos reais não foi medida** (a máquina não tinha nenhum).
- **Unidades `--user`:** fora do escopo; a medição do formato foi feita nelas, mas o comando olha só o escopo do sistema.
- **`.pacnew`/`.pacsave`:** ficou para outra fatia (P-25): exige varrer `/etc` em Rust (diretório ilegível, symlink, controle no caminho).

## Consequências
- **Falso positivo possível em órfãos:** o `pacman -Qdt` lista dependências que ninguém exige, e o usuário pode querê-las; por isso o texto não recomenda remover.
- **`Unknown` em vez de alarme falso:** um kernel compilado à mão, ou uma `/usr/lib/modules` ilegível, não vira "reinicie".
- **Symlink em `/usr/lib/modules` não conta:** um kernel real tem pasta de verdade; se alguma distribuição usar symlink, o resultado será `Unknown` ou `Needed` errado (não medido fora do Arch).
- Só Arch com systemd e pacman; em outro sistema o `pacman` ausente é erro (consistente com `inventory`).
- Habilita a aba da GUI (fatia 3), sem novo contrato: a GUI chamaria `nodusctl health --json`.

## Lacunas (não verificado)
- **`nodusctl health` e `--json` pela CLI no PC do dono** (a fiação de `/proc`, `systemctl` e `pacman` reais; o CI usa um runner falso).
- **`pacman -Qdtq` com órfãos reais:** a amostra de órfãos não foi capturada (o `-q` é um nome por linha, como o `pacman -Qq`).
- **Unidade falha do escopo do sistema:** medi a do usuário (`systemd-run --user`, removida com `reset-failed`); o formato é o mesmo de `systemctl --failed`, mas é inferência.
- **Fora do Arch:** a regra do kernel não foi medida em Debian, Ubuntu ou Fedora (P-21).
