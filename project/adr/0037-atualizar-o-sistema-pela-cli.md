# 0037: `nodusctl updates apply`: atualizar o sistema pela CLI, com `sudo pacman -Syu` fixo e confirmação dupla

**Data:** 2026-12-02
**Estado:** decidido e implementado (CLI no #497; botão da GUI no PR da Sessão 88). **Nenhuma atualização real foi executada**: ver "Não verificado" e o P-26. Texto escrito por IA, revisado só pelo dono.

## Contexto
O `nodusctl updates` (ADR 0008) só lista o que há para atualizar (`checkupdates` com fallback `pacman -Qu`, e `flatpak remote-ls --updates`). A SPEC §6.7 prevê "atualizar" e "nunca reiniciar sem consentimento", e a aba Atualizações da GUI mostra a lista sem poder agir. Pelo ADR 0027, a GUI só abre um terminal com um subcomando do `nodusctl`, então a ação precisa existir primeiro na CLI.

Lido em 2026-12-02 (`cli.rs`, `apply.rs`, `repos_sync.rs`, `process.rs`): `preset apply` já roda `sudo pacman -S --needed` com o terminal herdado (`run_interactive`), depois de um `[s/N]` do nodus; `repos sync` faz plano, um `[s/N]`, para no primeiro erro e recusa sem terminal. Nenhum subcomando atualiza o sistema.

## Decisão (escolha do dono em 2026-12-02: subcomando novo na CLI)
1. **`nodusctl updates apply`**, subcomando do `updates` (mesmo desenho de `history undo` e `repos sync`). Coleta a lista como o `updates`, mostra o plano, e só executa com terminal interativo. `--json` só imprime o plano e não executa. Sem nada a atualizar: "Nada a atualizar", sem perguntar.
2. **Pacman: `sudo pacman -Syu`, argv fixo.** Nunca `-Sy` sozinho nem `-Sy <pacote>` (no Arch, sincronizar o banco sem atualizar tudo é atualização parcial e pode quebrar o sistema), nunca `--noconfirm` nem `-y`, nunca lista de pacotes vinda de fora. O nodus não escolhe pacotes: quem decide o conjunto é o pacman.
3. **Confirmação dupla.** O `[s/N]` do nodus (mostra a lista do `checkupdates`) e o `[Y/n]` do próprio pacman (mostra a lista real, que pode diferir porque o `-Syu` sincroniza o banco). O nodus nunca responde pelo pacman (ADR 0027).
4. **Flatpak em passo separado**, com `[s/N]` próprio, como o ADR 0015: `flatpak update`, **sem flag de escopo** (hipótese: é o mesmo escopo do `remote-ls --updates` que gerou o plano; **não medido**, esta máquina não tem remote nem app Flatpak).
5. **Para no primeiro erro.** Se o pacman não concluir (código de saída diferente de 0, inclusive recusa no `[Y/n]`), o nodus diz isso e **não** pergunta do Flatpak.
6. **Lista possivelmente velha:** se a fonte for `pacman -Qu` (o `checkupdates` não existe ou falhou: P-27, Sessão 102; lista vazia nessa fonte diz que não prova que o sistema está em dia), o plano avisa que a lista vem do banco local; o `-Syu` busca a lista nova.
7. **Não reinicia.** Depois de um `-Syu` bem-sucedido, o texto sugere `nodusctl health` (que já detecta kernel novo sem reinício). O nodus não lê o resultado do `-Syu` para decidir nada.
8. **Sem histórico nesta fatia.** O `updates apply` não grava em `history.jsonl`, e o texto da CLI diz isso. Registrar exigiria uma versão nova do histórico (v6), a recusa explícita de `undo` e os parsers da GUI; fica como fatia própria, a registrar no PENDING.

## Alternativas
- **Botão da GUI que roda `pacman -Syu` direto:** descartada, quebra as decisões 1 e 3 do ADR 0027 (só comando da CLI, lista fechada).
- **Só mostrar o comando na GUI, com Copiar:** descartada pelo dono; não tira o atrito e não passa pela lista fechada.
- **Instalar só os pacotes da lista do `checkupdates` (`-S pacote...`):** descartada, é atualização parcial.
- **`--noconfirm` depois do `[s/N]` do nodus:** descartada, contraria o ADR 0027 e esconderia a lista real do pacman.
- **Gravar histórico já:** adiada (decisão 8), custa contrato novo.

## Consequências
- **Custo de reverter: médio.** O subcomando se remove sem migração (sem histórico, sem formato novo). Uma atualização feita **não** se desfaz por esta CLI (sem `undo`, e `pacman` não tem desfazer).
- Habilita: o botão "Atualizar no terminal" (PR 2) pelo mecanismo do ADR 0027, sem mudar a regra.
- Custa: toca o sistema (AGENTS.md §4). O PR 1 passa pelo `security-auditor` antes de sair de rascunho.
- Superfície nova: execução de `sudo`. Mitigação: argv constante testado por igualdade, sem argumento vindo de fora, sem `--noconfirm`, terminal obrigatório.

## Não verificado
- A saída e o código de saída do `pacman -Syu` respondendo `n`: a VM não tem `sudo` com terminal. Verificação no PC do dono.
- O escopo do `flatpak update` (hipótese da decisão 4), e o `flatpak update` com atualizações reais.
- `-Syu` interrompido no meio (rede, Ctrl-C) e o estado em que deixa o sistema: é do pacman, não foi provocado.

## Emenda de 2026-12-02: Ctrl-C no `run_interactive` (P-26 I-1, #526)
**Decisão:** `process::run_interactive` (usado por `updates apply`, `preset apply`, `undo` e o `undo` do Flatpak) sobrevive a SIGINT e SIGQUIT enquanto o filho roda, espera o filho e devolve o status dele, como o `system(3)`. Handlers condicionais de `signal-hook` 0.4.6 (sem features padrão), instalados uma vez; um contador de execuções ativas liga e desliga a flag `matar`, e com `matar` verdadeiro o handler emula a ação padrão. O `unregister` do `signal-hook` **não** restaura o padrão (doc do `signal-hook-registry`), por isso handlers permanentes com condição, e não registro por chamada. `libc`/`nix` direto foi descartado: exigem `unsafe`, e o workspace tem `unsafe_code = "forbid"`; o `unsafe` fica dentro do `signal-hook`.

**Limites conhecidos (auditoria do #526, só leitura de código, nada reproduzido):**
- **A proteção acaba quando `run_interactive` retorna.** `apply.rs` e `undo.rs` ainda rodam `after()` (`pacman -Q` e outros) e só depois `history::append`; um 2º Ctrl-C nessa janela mata o nodus antes de gravar o histórico. Corrigir pede segurar a `Guarda` até o `append` (muda os chamadores). **Decisão do dono em 2026-12-02: ficar como limite**; item novo no P-26.
  - **Atualização de 2026-12-08 (Sessão 94, leitura do código, não medido):** "segurar a `Guarda` até o `append`" **não fecha a janela**. O `after()` roda `RealRunner::run` (`process.rs`), que lança `pacman -Q`/`flatpak list` sem proteção e no mesmo grupo de processos do terminal; o 2º Ctrl-C os mata, `run` devolve `RunnerError::Failed`, o `after()` dá erro e o `?` sai antes do `append` (`apply.rs`, bloco do `after()`). A guarda até o `append` cobriria só a gravação. A correção completa pede a `Guarda` do antes do `exec` até o `append` **e** os filhos do `after()` em grupo de processos próprio (`CommandExt::process_group(0)`, sem `unsafe`); riscos a medir antes: `RealRunner::run` herda o stdin (SIGTTIN em grupo de fundo) e a mudança vale para todo `RealRunner::run`. Que o Ctrl-C mata o filho do `after()` **não foi provado por teste**. Segue como limite; reabre com Ctrl-C duplo observado no PC do dono.
- SIGTERM e SIGHUP (fechar o terminal) continuam matando o nodus com o filho vivo.
- Se o filho ignorar o SIGINT, o Ctrl-C não aborta o nodus durante a execução (é o comportamento do `system(3)`); sai por `kill` de outro terminal.
- Se o nodus nascer com SIGINT/SIGQUIT em `SIG_IGN` (script com `&`, alguns supervisores), a 1ª chamada troca isso pelo handler. Hipótese de borda, sem prova.
- Há janelas de microssegundos (entre `Guarda::nova` e o `spawn`, entre o `waitpid` e o `Drop`) em que o Ctrl-C é engolido sem efeito.
- **Premissa "o filho recebe o Ctrl-C do terminal":** vale para `pacman` e `flatpak` no mesmo grupo de processos. **Medida em 2026-12-09 (Sessão 100, #581, contêiner Arch, sudo 1.9.17p2 NOPASSWD; não é o PC do dono):** com o `sudo` usando pty (o pacman fica em sessão e `pts/1` próprios), 1 `^C` no `[Y/n]` do pacman interrompe o pacman, o `sudo` sai com 130 e o nodus sobrevive e diz isso (código Some(130)), sem processo sobrando. ~~**Continua não medido:** o `^C` no prompt de senha do sudo (o bug original só aparecia ali)~~ **medido em 2026-12-09 (Sessão 101, #583, contêiner Arch, sudo 1.9.17p2 com senha; não é o PC do dono):** 1 `^C` no `[sudo] password for tester:` aborta o `sudo` (`sudo: a password is required`, código 1, igual sem o nodus); o nodus (no grupo do terminal, junto do 1º `sudo`) sobrevive, diz `` `sudo pacman -Syu` não concluiu: `sudo` terminou com erro (código Some(1)) ``, sem processo sobrando. **2 `^C` com o pacman já em transação** (hook pós-transação falso que ignora SIGINT, pacotes já atualizados; **não** é a extração de arquivos): os dois chegam ao pacman (`Interrupt signal received` duas vezes), que segue e termina com 0; o nodus sobrevive, sai com 0 e imprime o aviso final; sem processo sobrando nem `db.lck`; sem o nodus o resultado é igual. **Com `Defaults !use_pty` (Sessão 103, #596, mesmo contêiner):** o pacman fica no grupo do nodus, e o resultado dos dois cenários é o mesmo. **Continua não medido:** o PC do dono (o `sudoers` dele de fato) e o `^C` durante a extração de arquivos; verificação: um `nodusctl updates apply` real com Ctrl-C.
- Falha ao registrar o handler: o programa **não** executa (erro `Spawn`), e `apply`/`undo` gravam essa tentativa no histórico como falha, igual a qualquer erro de início.
- Dependência nova: `signal-hook` 0.4.6 (MIT OR Apache-2.0), mais `signal-hook-registry` 1.4.8 e `errno` 0.3.15 no `Cargo.lock`. Medido: crates.io (mantenedor `vorner`, release de 2026-10-31) e OSV sem aviso para as duas versões do `signal-hook*`; `cargo-deny` verde no CI. Não medido: `cargo audit` local (proibido na VM).
