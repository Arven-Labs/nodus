# 0022: `dotfiles adopt`: pasta-fonte espelhando o HOME, cópia conferida e troca atômica por symlink

**Data:** 2026-11-16

## Contexto
O ADR 0021 entregou só o relatório de dotfiles. O dono decidiu em 2026-11-16 que **vincular dotfile entra no MVP** (critério 11). Medido no `$HOME` dele: os cinco dotfiles da lista padrão (`.bashrc`, `.bash_profile`, `.bash_logout`, `.profile`, `.gitconfig`) são **arquivos reais** e não existe pasta-fonte; um `link` que só cria symlink onde o alvo não existe não teria o que fazer. A primeira escrita útil é **adotar**: levar o arquivo real para uma pasta-fonte e deixar um symlink no lugar.

É escrita em arquivo real do usuário (AGENTS §4; `SECURITY.md` §4, classe "escrita de usuário": plano e confirmação). O histórico atual (v3) é feito para pacotes e não comporta o registro.

## Decisão
1. **Modelo (escolha do dono):** uma **pasta-fonte que espelha o HOME** (`<dir>/.bashrc` para `~/.bashrc`), configurada por `dotfiles_dir` no `config.toml` (ADR 0018, versão 1). Estilo stow. O formato do preset não muda. A pasta é um repositório Git **privado**, fora do workspace (escolha do dono); o nodus **não** configura nem roda Git nela.
2. **`nodusctl dotfiles adopt <caminho>`** (caminho relativo ao HOME, regras do `validate_path` do ADR 0021, inclusive a denylist). Um arquivo por vez; só arquivo comum (pasta inteira e symlink ficam fora). Limite de **1 MiB**.
3. **Sequência**, cada passo só depois de o anterior dar certo:
   1. plano mostrado (origem, destino, tamanho, aviso de segredo) e `Executar? [s/N]` (só `s`/`sim`; sem terminal interativo, recusa);
   2. cópia para `<dir>/<caminho>` com `create_new` (**nunca sobrescreve**; destino existente é recusa), preservando só os 9 bits de permissão (sem setuid/setgid/sticky), com `fsync`;
   3. **conferência byte a byte** da cópia contra o original;
   4. conferir de novo que o original **não mudou** (tamanho, `mtime`, `dev` e `ino`) desde a leitura;
   5. criar o symlink temporário `.<nome>.nodus-<pid>` no mesmo diretório do original e **`rename` por cima** dele (atômico: quem lê vê o arquivo antigo ou o link, nunca nada).
   Falha em qualquer passo antes do 5 deixa o original intacto e remove **só** a cópia que o nodus criou.
4. **A cópia conferida é o backup.** Depois da troca o conteúdo original só existe na pasta-fonte; por isso a ordem acima. Sem `.bak` no HOME.
5. **Symlink absoluto**, apontando para o caminho real (`canonicalize`) da pasta-fonte, mostrado assim no plano.
6. **Recusas** (nada é alterado): origem que é symlink, pasta ou outro tipo; origem acima de 1 MiB; algum componente do **pai** da origem (dentro do HOME) é symlink (T2); `dotfiles_dir` ausente, não configurada, relativa, inexistente ou dentro de um componente da denylist; pasta-fonte que contém o próprio arquivo; destino existente.
7. **Histórico v4, só para dotfile** (a leitura continua aceitando v1 a v3): `manager = "dotfiles"`, `action = "adopt"`, `dir` (caminho absoluto da pasta-fonte, para o `undo` futuro não depender do config de hoje), nomes validados por `validate_path`. Pacman e Flatpak continuam gravando v3. A leitura estrita vale: um nodus antigo recusa a linha (`UnsupportedVersion`), como no ADR 0014.
8. **`history undo` de entrada v4 recusa** com mensagem clara (a reversão é a fatia seguinte). O arquivo continua na pasta-fonte e o dono pode desfazer à mão. *(Emenda, ADR 0023: a reversão existe; o `undo` de adoção copia o conteúdo atual da fonte de volta e grava uma linha v4 `remove` com `undoes`. O `parse_line` v4 passou a aceitar essa combinação.)*
9. **Sem dependência nova.** `O_NOFOLLOW` exigiria o crate `libc`; em vez disso: `symlink_metadata`, abrir, e comparar `dev`/`ino` do arquivo aberto com o observado.

## Alternativas
- **Seção `[[dotfiles]]` no preset:** descartada pelo dono; muda o parser do preset e mistura "instalar" com "editar arquivo real".
- **Copiar para o HOME em vez de linkar:** descartada pelo dono; editar no HOME não atualiza a fonte e a divergência vira o problema.
- **`link` primeiro (só onde o alvo não existe):** descartada pelo dono; não faria nada na máquina dele até existir `adopt`.
- **`mv` do original para a pasta:** descartada; entre sistemas de arquivos é copiar e apagar, com janela sem arquivo no HOME.
- **Apagar o original e criar o link:** descartada; mesma janela.
- **`.bak` ao lado do original:** descartada; lixo no HOME e a cópia conferida já é o backup.
- **`--force` para sobrescrever destino:** descartada; é o caminho para perder dado.
- **Reaproveitar o v3 com `manager = "pacman"`:** descartada; validaria o nome pela regra errada. **Arquivo de histórico separado:** descartada; quebra a numeração do `undo`.
- **Varrer o conteúdo à procura de segredo:** descartada; o nodus não lê para classificar (ADR 0021). O plano só avisa.

## Consequências
- Habilita levar os dotfiles para uma pasta versionável com um comando e confirmação, sem janela de perda.
- O conteúdo do arquivo **é lido e copiado** para uma pasta que vira repo: vazamento de segredo é risco real e fica com o dono. O plano avisa em destaque (por exemplo token na URL do `.gitconfig`).
- Programas que reescrevem o arquivo (editor com salvamento atômico, ferramentas que regravam a configuração, o desktop) podem trocar o symlink por um arquivo comum e divergir da pasta-fonte. Confiança **baixa** sobre quais fazem isso; `nodusctl dotfiles` já mostra `arquivo` no lugar de `symlink`, então a divergência aparece. A verificar no Arch real.
- Dois processos do nodus adotando o mesmo arquivo ao mesmo tempo: o `create_new` faz o segundo recusar; sem trava além disso.
- Reabrir se: o limite de 1 MiB atrapalhar, ou se `link`/`undo` pedirem outro formato de registro.

## Lacunas
- **Resíduo de corrida (declarado):** um processo do mesmo usuário ainda pode trocar o original entre a conferência e o `rename`; as checagens de `mtime`/`ino` estreitam a janela, não a fecham. O usuário é a fronteira de confiança.
- **Implementado no PR #66** (testes primeiro, CI vermelho nas rodadas de core, config e `adopt_file`; mutação de propósito: 7 quebras derrubaram 9 testes). Verificado no Arch em 2026-11-16: num ensaio com `HOME=/tmp/hx` (adotar, listar, histórico, `undo` recusado, adotar de novo recusado) e numa adoção real do `.bash_logout` (21 bytes, `diff` igual, histórico real com v3 e v4 juntos). O comportamento de `git config --global`, editores e KDE com o symlink segue **não verificado**.
- **A checagem de "o original mudou" não pega tudo:** compara tamanho, `mtime`, `dev` e `ino`. Uma regravação do **mesmo tamanho dentro do mesmo tick do relógio do kernel** (alguns milissegundos) não muda o `mtime` e passa. Os testes mudam o tamanho de propósito.
- **Pastas vazias podem sobrar:** se a falha vem depois de criar `.config/git/` na pasta-fonte, só o arquivo copiado é removido; as pastas ficam (não perdem dado).
- **`dotfiles_dir` na leitura do config só confere a forma** (absoluta, sem `..`, `.`, `//` nem caractere de controle); HOME e denylist são conferidos no `adopt`, que conhece o HOME. O erro aparece ao adotar, não ao ler o config.
- **Ganchos de teste no código de produção:** `adopt_file` recebe dois closures (`after_copy`, `before_swap`), vazios no uso real, para testar as recusas no meio da operação de forma determinística.
- O teste `sem_permissao_na_pasta_fonte...` sai sem checar nada se rodar como root, porque a escrita passaria; no CI (usuário comum) roda. Não verificado se o runner é root. (Desde 2026-12-26, `falha_ao_gravar_o_historico...` não depende mais de permissão: o histórico é trocado por uma pasta na hora da resposta.)
- Não verificado: o comportamento de `git config --global`, editores e KDE com o symlink; só se sabe no Arch real.
- **Emenda de 2026-12-12 (`dotfiles dir set`, PR #604):** a pasta-fonte também se grava por `nodusctl dotfiles dir set <pasta>`, sem editar o `config.toml` à mão. O `set` confere o mesmo que o `adopt` (existe, é pasta, `validate_dir`: não é o HOME nem pasta de segredo; reusa a função pura do núcleo, não duplica a regra) e grava o caminho **real** (`canonicalize`), dizendo o valor anterior quando muda. `write_dotfiles_dir` (`config.rs`) recusa o que a leitura recusaria (`check_dir_shape`), para o config não ficar ilegível, e preserva o resto do config. Só `set`: `unset` e `show` não existem (YAGNI). **Limites abertos no P-29:** HOME que é symlink (a comparação com o HOME é por texto, igual ao `adopt`), pasta de outro dono ou gravável por outros, caractere de formato (bidi) no caminho.
- **Emenda de 2026-12-13 (P-29 a4, PR #632):** a denylist da pasta-fonte também vale pelo **destino** de uma pasta de segredo que seja symlink (`~/.ssh -> /mnt/cofre/ssh`): o CLI resolve as de nome fixo (`denied_dirs` no núcleo, `check_source_dir` no CLI) e recusa a pasta-fonte canônica dentro do destino, em `dir set`, `adopt`, `link`, `link --all` e `history undo`. No `link --all` isso recusa o lote inteiro (o ADR 0030, item 4, "pulado", segue valendo para a denylist por texto). Limites: `snapshot` não checa a denylist ao gravar; pasta-fonte que contém o destino do segredo passa; bind mount; ver o P-29.
- **Emenda de 2026-12-13 (P-29 a4b, PR #648):** a pasta-fonte que CONTÉM uma pasta de segredo também é recusada em `dir set`, `adopt`, `link` e `link --all`, pelo destino de um symlink e pelo caminho léxico (um ancestral do HOME, ou `~/.config`, contém `~/.config/gh`). O `history undo` só recusa "dentro": desfazer não grava na pasta-fonte, e o `dir` vem do histórico, onde mudar o `dotfiles_dir` não ajuda. Quem espelha o HOME inteiro ou versiona `~/.config`, `~/.claude`, `~/.ssh` ou o `~/.npmrc` dentro da pasta-fonte fica recusado até tirar o segredo dela. Isto substitui o limite "pasta-fonte que contém o destino do segredo passa" da emenda anterior.
- **Emenda de 2026-12-26 (P-26, PR #803):** `adopt`, `link` e `link --all` recusam o próprio arquivo de histórico do nodus (adotado, ele viraria um symlink, que o `history` não segue). A regra mora na CLI (`check_not_history`), não na denylist do núcleo, porque o caminho muda com `XDG_STATE_HOME` e o `validate_path` também vale na leitura do histórico. No `link --all` o item é pulado. Limites no P-26.
- **Emenda de 2026-12-13 (P-29 a4c, PR #661):** o `snapshot`, que grava `<pasta-fonte>/.nodus/snapshots/`, recusa pasta-fonte **dentro** de uma pasta de segredo (por texto, `validate_dir`, e pelo destino de um symlink, `check_source_dir_inside`), contra o HOME real. Só o lado "dentro": o snapshot não copia segredo, então a pasta-fonte que contém uma pasta de segredo (layout stow) segue gravando. Um HOME absoluto inexistente continua gravando (texto cru); outro erro ao resolvê-lo falha fechado. Isto substitui o limite "`snapshot` não checa a denylist ao gravar" da emenda do a4. `status` e `compare` só leem e não checam.
- **Emenda de 2026-12-29 (P-29 a4, variantes, PR #906):** a denylist da pasta-fonte também resolve o destino das variantes sem nome fixo do primeiro nível do HOME (`.claude*` fora `.claude`, que é nome fixo, e `*_history`), encontradas com `read_dir` no HOME real (`denied_variants` no CLI, `is_denied_home_variant` no núcleo). Vale nos mesmos comandos do a4 (`dir set`, `adopt`, `link`, `link --all`, `snapshot` e `history undo`), inclusive symlink pendurado. `*_history` aninhada (`.config/fish/fish_history`) e descendentes de nomes fixos ficam de fora (só o primeiro nível). Nome fora de UTF-8 casa pelos bytes ASCII preservando o caminho original; erro ao listar o HOME fora `NotFound`/`NotADirectory` falha fechado. Limites: caractere de controle no nome sai cru em stderr; variante em loop/ilegível bloqueia também `snapshot`/`undo`. Ver P-29.
- Este ADR foi escrito por IA e revisado só pelo dono; nenhuma revisão externa.
