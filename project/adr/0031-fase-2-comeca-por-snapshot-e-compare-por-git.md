# 0031: Fase 2 começa por snapshot e compare por git, sem Core

**Data:** 2026-11-21
**Estado:** decidido. Em 2026-11-22 o dono passou a implementar: a fatia 1 (`nodusctl snapshot`) está mesclada (ADR 0032, PR #122); o `compare` (fatia 2) segue sem plano. O item 4 abaixo descreve o estado de 2026-11-21.

## Contexto
O `ROADMAP.md` descreve a Fase 2 como "Windows (WinGet), Core central, multi-device, tarefas remotas com aprovação": quatro frentes. A dor concreta vem do `SPEC.md` §16 (critérios multi-device): dois computadores, o mesmo preset nos dois, mudanças sincronizadas, divergências e falhas visíveis, operação local sem o Core. A pesquisa de reuso do workspace (2026-11-13) deixou em aberto se o nodus orquestra ferramentas prontas (osquery, Ansible, MeshCentral, Headscale) ou reimplementa. O Core remoto está fora do modelo de ameaças (`SECURITY.md` §8) e é área de risco (AGENTS §4): autenticação, enrollment, credenciais. O SPEC §15 diz para não construir solução empresarial antes de validar o uso pessoal e multi-device.

## Decisão (escolha do dono em 2026-11-21)
1. **O primeiro recorte da Fase 2 é "snapshot e compare por git", sem servidor e sem rede:** cada máquina grava um snapshot (inventário e estado do preset, em JSON versionado, sem segredos) no repositório que já guarda o preset e os dotfiles, e um `compare` lê os snapshots e mostra as divergências. Cobre os critérios 2, 3 e 4 do SPEC §16; o 5 (operar local sem Core) vem de graça.
2. **Core, Windows e tarefas remotas ficam para depois** deste recorte, não descartados.
3. **Gatilho para reabrir:** se o recorte mostrar que git não basta (tempo real, tarefas remotas, enrollment), decide-se o Core com um ADR próprio, e só então a pergunta "orquestrar ou reimplementar" (a pesquisa de reuso aponta adaptadores sobre ferramentas prontas, com Headscale/MeshCentral à vista). Antes do Core, atualizar o `SECURITY.md` (enrollment, autenticação mútua, revogação).
4. **Nada foi implementado.** Este ADR só registra a escolha; a fatia seguinte começa por plano e testes primeiro (plan mode).

## Alternativas
- **Não começar a Fase 2 (fechar a 1.5 e usar antes):** descartada pelo dono em favor do recorte A, que é pequeno e reversível; segue válida como argumento (o ROADMAP diz que cada fase só começa com a anterior validada, e a GUI ainda tem itens não vistos na janela real).
- **Core mínimo agora (B):** descartada; é a decisão mais difícil de reverter (protocolo, credenciais), toca segurança, e exigiria antes resolver "orquestrar ou reimplementar" e o modelo de ameaças.
- **Windows primeiro (C, WinGet):** descartada por ora; só vale se o dono usa Windows e o testa à mão (build só no PC dele, ADR 0017 do workspace).

## Consequências
- Valida a necessidade de um Core antes de pagar por ele, sem superfície de rede nova.
- O formato do snapshot é dado persistente: versionar desde o início, como o histórico v1 a v4 (leitura estrita, versão desconhecida recusada), e nunca incluir segredos nem o conteúdo dos arquivos.
- Custo de reverter: médio (um formato novo e um comando; remover é fácil enquanto ninguém depender dele).
- O dono tem as máquinas para verificar à mão; sem uma segunda máquina real, a verificação cairia em HOMEs de mentira.

## Emenda (2026-11-29): sem Windows e só Arch, o roadmap não é reordenado; gatilho para APT e DNF
**Contexto.** O recorte desta decisão está feito (snapshot, compare, preset por máquina, `repos sync`). O que o ROADMAP lista a seguir (WinGet, Core central, tarefas remotas) depende de uma máquina Windows ou de decisões caras, e o dono não tem Windows nem Linux fora do Arch (resposta do dono, 2026-11-29). Lido no código: `pacman` aparece centenas de vezes no `nodus-core` (`preset.rs` 286, `status.rs` 64, `updates.rs` 60, só contagem; não li os arquivos) e o único `trait` é o `CommandRunner`; não há abstração de gerenciador de pacotes, e `Manager` (`history.rs`) é um `enum` com os valores atuais.
**Decisão (escolha do dono).** Não reordenar. **APT e DNF não sobem de prioridade sem uso real**, e o WinGet segue descartado até haver Windows (o item "Windows primeiro" acima já dizia isso). Suportar **uma** distribuição nova por vez não contradiz o SPEC §15 ("não suportar todas de uma vez").
**Gatilho para reabrir (P-21).** O dono passar a usar Debian, Ubuntu ou Fedora (PC, servidor, VPS) e querer o preset nele. Primeiro passo nesse caso: um spike descartável medindo a saída de `apt` ou `dnf` em contêiner (como o P-10 e o PKGBUILD; exige exceção do dono ao ADR 0017 do workspace), e só depois um ADR da abstração de gerenciador, com o corte medido.
**Alternativas descartadas.** (B) Linux ampliado antes de Windows: sem dor concreta, e o corte toca `preset`, `status`, `snapshot`, `history` e `undo`, além do `Manager` no formato do histórico (v3 a v5) e no snapshot, que um nodus antigo recusa (`UnsupportedVersion`): custo de reverter médio a difícil. (C) Core central mínimo: custo de reverter difícil (contrato público e dado de outros dispositivos), toca autenticação e rede (AGENTS.md §4), e já foi adiado de propósito por este ADR.
**Custo de reverter desta emenda:** fácil (só registro). Confiança média: a dor concreta depende do uso do dono, que pode mudar.

## Lacunas
- Confiança média: não há protótipo nem medida do que um snapshot útil precisa conter nem de como o `compare` lida com capacidades diferentes entre máquinas (critério 2 do SPEC).
- Este ADR foi escrito por IA e revisado só pelo dono.
