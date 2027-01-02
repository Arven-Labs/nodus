//! Apoio aos testes: diretório temporário único, apagado no fim. Nunca toca no `$HOME` real.

use std::io::{BufRead, Cursor, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use nodus_core::history::{HistoryEntry, parse_line, to_line};

/// Bytes que as entradas ocupam no arquivo do histórico (linha + `\n`).
pub fn bytes_das_linhas(entradas: &[HistoryEntry]) -> u64 {
    entradas.iter().map(|e| to_line(e).len() as u64 + 1).sum()
}

/// Histórico 0600 com exatamente `livre` bytes até o teto. O enchimento não é JSON de propósito:
/// a gravação só olha o tamanho.
pub fn historico_com_espaco(path: &Path, livre: u64) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let tamanho = crate::history::MAX_HISTORY_BYTES - livre;
    std::fs::write(path, vec![b'#'; tamanho as usize]).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

/// As entradas acrescentadas depois do enchimento de `historico_com_espaco(path, livre)`.
pub fn linhas_depois_do_enchimento(path: &Path, livre: u64) -> Vec<HistoryEntry> {
    let bytes = std::fs::read(path).unwrap();
    let inicio = (crate::history::MAX_HISTORY_BYTES - livre) as usize;
    std::str::from_utf8(&bytes[inicio..])
        .unwrap()
        .lines()
        .map(|linha| parse_line(linha).unwrap())
        .collect()
}

/// Põe uma pasta no lugar do histórico: daqui em diante a gravação falha.
pub fn quebrar_historico(path: &Path) {
    let _ = std::fs::remove_file(path);
    std::fs::create_dir_all(path).unwrap();
}

/// Um histórico que não pode ser criado: o pai dele é um arquivo comum.
pub fn historico_impossivel(dir: &Path) -> PathBuf {
    let arquivo = dir.join("arquivo-no-lugar-da-pasta");
    std::fs::write(&arquivo, "x").unwrap();
    arquivo.join("history.jsonl")
}

/// A recusa antes da pergunta quando a causa é o teto de 8 MiB.
pub fn recusa_pelo_teto(comando: &str, path: &Path, fecho: &str) -> String {
    format!(
        "`{comando}` registra o que faz no histórico e ele não pode ser gravado: o histórico {} passaria de 8 MiB; mova o arquivo para outro lugar e tente de novo. {fecho}",
        path.display()
    )
}

/// A mesma recusa no `history undo`: mover o arquivo tiraria a entrada do alcance do undo.
pub fn recusa_do_undo_pelo_teto(path: &Path, fecho: &str) -> String {
    undo_pelo_teto(path, "rode à mão o que o plano acima mostra", fecho)
}

/// Na adoção de dotfile o destino ainda é um symlink para a fonte: a ordem importa.
pub fn recusa_do_undo_de_adocao_pelo_teto(path: &Path, fecho: &str) -> String {
    let saida = "remova o symlink no HOME e só depois copie para lá o arquivo da pasta-fonte";
    undo_pelo_teto(path, saida, fecho)
}

fn undo_pelo_teto(path: &Path, saida: &str, fecho: &str) -> String {
    format!(
        "`history undo` registra o que faz no histórico e ele não pode ser gravado: o histórico {} passaria de 8 MiB. Mover o arquivo libera espaço, mas o `history undo` deixa de achar as entradas dele; para desfazer esta, {saida}. {fecho}",
        path.display()
    )
}

/// Texto inteiro (`{:#}`) da recusa de `adopt`/`link` sobre o próprio histórico.
pub fn recusa_do_proprio_historico(dotfile: &str) -> String {
    format!(
        "dotfile {dotfile:?}: o nodus grava o próprio histórico neste arquivo, então não o adota nem liga"
    )
}

/// A recusa antes da pergunta, qualquer que seja a causa: confere o começo e o fecho.
pub fn confere_recusa(erro: &str, comando: &str, fecho: &str) {
    let comeco =
        format!("`{comando}` registra o que faz no histórico e ele não pode ser gravado: ");
    assert!(erro.starts_with(&comeco), "{erro}");
    assert!(erro.ends_with(&format!(". {fecho}")), "{erro}");
}

/// Outra causa que não o teto: o texto do teto do `history undo` não pode aparecer.
pub fn confere_causa_sem_teto(erro: &str, causa: &str) {
    assert!(erro.contains(causa), "{erro}");
    assert!(!erro.contains("8 MiB"), "{erro}");
}

/// Entrada do usuário que, ao ser lida (depois da checagem do histórico), põe uma pasta no lugar
/// do arquivo: o `append` de depois falha.
pub struct RespondeEEstraga {
    resposta: Cursor<Vec<u8>>,
    historico: Option<PathBuf>,
}

impl RespondeEEstraga {
    pub fn novo(resposta: &str, historico: &Path) -> Self {
        Self {
            resposta: Cursor::new(resposta.as_bytes().to_vec()),
            historico: Some(historico.to_path_buf()),
        }
    }

    fn estraga(&mut self) {
        if let Some(path) = self.historico.take() {
            quebrar_historico(&path);
        }
    }
}

impl Read for RespondeEEstraga {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.estraga();
        self.resposta.read(buf)
    }
}

impl BufRead for RespondeEEstraga {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        self.estraga();
        self.resposta.fill_buf()
    }

    fn consume(&mut self, amt: usize) {
        self.resposta.consume(amt);
    }
}

/// Entrada do usuário que, ao ser lida (depois do plano e das checagens), roda uma ação: o que
/// muda no disco enquanto a pergunta está aberta.
pub struct RespondeEFaz {
    resposta: Cursor<Vec<u8>>,
    acao: Option<Box<dyn FnOnce()>>,
}

impl RespondeEFaz {
    pub fn novo(resposta: &str, acao: impl FnOnce() + 'static) -> Self {
        Self {
            resposta: Cursor::new(resposta.as_bytes().to_vec()),
            acao: Some(Box::new(acao)),
        }
    }

    fn faz(&mut self) {
        if let Some(acao) = self.acao.take() {
            acao();
        }
    }
}

impl Read for RespondeEFaz {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.faz();
        self.resposta.read(buf)
    }
}

impl BufRead for RespondeEFaz {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        self.faz();
        self.resposta.fill_buf()
    }

    fn consume(&mut self, amt: usize) {
        self.resposta.consume(amt);
    }
}

/// Troca uma pasta por um symlink para ela mesma, movida para `fora`: o conteúdo visto através do
/// caminho é idêntico.
pub fn trocar_por_symlink(pasta: &Path, fora: &Path) {
    std::fs::rename(pasta, fora).unwrap();
    std::os::unix::fs::symlink(fora, pasta).unwrap();
}

static CONTADOR: AtomicUsize = AtomicUsize::new(0);

pub struct TmpDir(PathBuf);

impl TmpDir {
    pub fn novo() -> Self {
        let n = CONTADOR.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!("nodus-cli-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        TmpDir(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
