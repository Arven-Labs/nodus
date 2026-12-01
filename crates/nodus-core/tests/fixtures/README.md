# Amostras de saída de pacman e Flatpak

Trechos curtos de saída **real**, medidos em 2026-11-12 num Arch Linux (pacman 7.1.0 / libalpm 16.0.1, Flatpak 1.18.4, checkupdates 1.13.1, `LANG=en_US.UTF-8`) e editados: só pacotes públicos, nada de caminho de home nem nome de usuário. Contexto e decisões: `project/adr/0008-formato-de-saida-pacman-flatpak.md`.

| Arquivo | Comando | Observação |
|---|---|---|
| `flatpak_list_app.tsv` | `flatpak list --app --columns=application,version,branch,origin,installation` | 5 colunas; instalação `user`. Medido depois do spike, com `org.nongnu.lingot` instalado com `--user` |
| `flatpak_list_runtime.tsv` | `flatpak list --runtime --columns=application,version,branch,origin` | Tabulação como separador; versão pode ser **vazia** (tab duplo); mesmo ID com ramos diferentes |
| `flatpak_remote_ls_updates.tsv` | `flatpak remote-ls --updates --columns=application,version,branch` | Sem coluna da versão instalada |
| `pacman_qu.txt` | `pacman -Qu` | `nome velha -> nova`; olha o banco local, que pode estar velho |
| `checkupdates.txt` | `checkupdates` | Mesmo formato, mas sincroniza uma cópia temporária do banco |
| `pacman_q_edge.txt` | `pacman -Q` | Epoch (`1:`), `+` e `rc` na versão; `paru` e `kwin-x11` são pacotes "foreign" (`-Qm`) |

### Saúde (`nodusctl health`, ADR 0035)

Medido em 2026-12-01 num Arch Linux (systemd 262.2, pacman 7.x). Unidade criada de propósito no escopo do usuário (`systemd-run --user --unit=nodus-medida /bin/false`) e removida com `reset-failed`; o formato é o mesmo de `systemctl --failed` do sistema.

| Arquivo | Comando | Observação |
|---|---|---|
| `systemctl_failed.txt` | `systemctl --failed --plain --no-legend --no-pager` | `unit load active sub descrição`, separados por espaço; a descrição tem espaços e é texto livre (ignorada). Sem unidade falha a saída é **vazia** e o código é 0. Sem `--plain` vem um `●` na frente; `--output=json` também funciona (não usado) |

Medido sem amostra: `pacman -Qdtq` sai com **código 1 e saída vazia** quando não há órfão (a máquina não tinha nenhum); o formato com órfãos (`-q`: um nome por linha, como o `pacman -Qq`) **não foi capturado**. `/usr/lib/modules` tinha só `7.3.6-arch1-2` enquanto `uname -r` dava `7.3.5-arch1-1` (e `pacman -Q linux` dá `7.3.6.arch1-2`, com ponto).

**Lacunas:** a amostra de `flatpak list --app` (medida em 2026-11-12, depois do spike) cobre só uma instalação `--user`; uma instalação de sistema (`system` na última coluna) **não foi medida**. O caso de versão vazia vem dos runtimes, não de um app.
