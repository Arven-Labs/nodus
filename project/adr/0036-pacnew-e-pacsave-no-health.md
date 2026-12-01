# 0036: `.pacnew` e `.pacsave` no `nodusctl health`, varredura de `/etc` só de leitura

**Data:** 2026-12-01
**Estado:** decidido e implementado (PRs #401, núcleo, e #409, CLI; Sessão 84). Estende o ADR 0035. A varredura foi provada só com árvore temporária: **nenhum `.pacnew` real foi visto** e o comando não foi rodado pela CLI no PC do dono (ver Lacunas).

## Contexto
O `pacman` não sobrescreve um arquivo de configuração que o usuário alterou: grava a versão nova ao lado, como `<arquivo>.pacnew`, e guarda a configuração de um pacote removido como `<arquivo>.pacsave`. Ninguém avisa, e o arquivo novo pode trazer opções que o antigo não tem. O `health` (ADR 0035) não olhava isso; `grep` em `crates/` (2026-12-01) não achava `pacnew` nem `pacsave` fora de comentários sobre `-n` no `undo`. Escolhido pelo dono, em plan mode, **antes** da aba da GUI, para o `--json` ficar completo e a GUI consumir um contrato só.

## Decisão (escolhas do dono em plan mode, 2026-12-01, mais o que a implementação fixou)
1. **Quarta verificação do `health`**, só leitura, sem root, sem rede. `Health.config` é um campo **novo e aditivo** no JSON: `{"files": [{"path", "kind": "pacnew"|"pacsave"}], "unreadable_dirs": N}`. Quem já lê o JSON não quebra. O código de saída continua 0.
2. **A CLI varre, o núcleo decide** (mesmo padrão de `module_dir_names`). `scan_etc` percorre `/etc` e entrega caminhos e uma contagem (`EtcScan`); `classify_config_file` e `config_scan` (núcleo, puros) filtram e ordenam. `collect_health` ganhou o 4º parâmetro.
3. **O que conta como achado:** caminho absoluto sob `/etc/`, cujo **nome** (depois da última barra) termine em `.pacnew` ou `.pacsave` com algo antes do sufixo. Recusados: `x.pacnewx`, `x.pacnew.bak`, `x.pacorig`, `/etc/.pacnew`, `/etc/a/.pacnew`, fora de `/etc/`, pasta com esse nome.
4. **A varredura não segue symlink e só conta arquivo regular** (`DirEntry::file_type` não segue). Um link para pasta não é percorrido; um link chamado `x.pacnew` não conta. **Teto de profundidade 12** (a árvore real tem 3 níveis): uma pasta além do teto não é varrida e entra na contagem.
5. **"Nenhum" só vale com a cobertura à vista.** Pasta que não abre (sem permissão) ou funda demais soma em `unreadable_dirs`; o texto diz quantas e que só o root lê as sem permissão (`sudo nodusctl health` as inclui). Medido nesta máquina: **10+ pastas ilegíveis para o usuário** (`sudoers.d`, `polkit-1/rules.d`, `ssl/private`, `credstore`…), exatamente onde um `.pacnew` costuma importar.
6. **Caminho inteiro no JSON; no terminal passa por `plain`** (controle vira `?`), a lição do P-24. Nome fora de UTF-8 é **ignorado** (não vira caminho).
7. **O texto diz o que faz o achado sumir, e o nodus não executa nada:** `.pacnew` → comparar com o seu arquivo (`pacdiff`, do pacman-contrib "se instalado", ou `diff`) e apagar o `.pacnew`; `.pacsave` → apagar se não precisar mais. Cada dica só aparece se aquele tipo apareceu.

## Alternativas
- **`walkdir`:** descartada. Dependência nova pede avaliação e aprovação (AGENTS.md §3E), e um laço com pilha de `read_dir` resolve numa árvore rasa.
- **`pacman -Qii`/`-Qkk` (lista `backup files` e `MODIFIED`):** descartada. Não diz se o `.pacnew` existe; o arquivo no disco é a evidência.
- **`find` ou `pacdiff -o` externos:** descartadas. Dependência de programa (o `pacdiff` nem é do `pacman`) e de formato, sem ganho.
- **Seguir symlink:** descartada. Pode sair de `/etc` ou girar em laço; custo aceito: um `/etc/foo` que é link para outra árvore não é varrido.
- **Esconder a pasta ilegível (só listar achados):** descartada. Dá "nenhum" falso justamente onde o usuário comum não enxerga.
- **Descartar em silêncio o arquivo de nome com controle:** descartada para o núcleo (esconderia achado); a neutralização fica no render.
- **`health --fix` ou apagar/mesclar o arquivo:** descartada, é escrita no sistema (AGENTS.md §4); pede ADR e plan mode próprios.

## Consequências
- **Cobertura depende de quem roda:** como usuário, o resultado traz "N pastas não varridas"; como root, não. O nodus não eleva privilégio por conta própria.
- **Só `/etc`:** o `.pacnew` pode aparecer onde o `backup=` de um PKGBUILD o pôr; **não medi** nenhum caso fora de `/etc`, então um achado fora dele não aparece.
- **Falso positivo possível:** um `.pacnew` antigo que o usuário já mesclou à mão e esqueceu de apagar continua aparecendo até ser apagado, que é o que o texto manda fazer.
- Habilita a aba da GUI com um contrato só (`nodusctl health --json`).

## Lacunas (não verificado)
- **`.pacnew`/`.pacsave` reais:** a máquina de medição não tem nenhum; a prova usa árvore temporária (14 mutações, nomes na Sessão 84).
- **A fiação `scan_etc(/etc)` e o `--json` pela CLI:** o CI não varre o `/etc` real; **no PC do dono ainda não rodou**.
- **Fora de `/etc`** (ex.: `/boot`, `/usr/share`) e **nome fora de UTF-8:** não cobertos.
- **Comportamento como root** (as pastas hoje ilegíveis): não exercitado.
- **O teste da pasta sem permissão** pressupõe que o CI não roda como root; rodou como usuário comum (o teste passou no verde e a mutação C4 o derrubou).
