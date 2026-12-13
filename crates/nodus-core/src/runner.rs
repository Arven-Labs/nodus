//! Costura para processos externos: o core pede, quem chama decide como executar.

use thiserror::Error;

/// Executa um programa com lista de argumentos (nunca string de shell, T7) e devolve a saída padrão.
pub trait CommandRunner {
    fn run(&self, program: &str, args: &[&str]) -> Result<String, RunnerError>;
}

/// Como o programa terminou, em palavras para a pessoa (e não o `Debug` do `Option`).
pub fn exit_description(code: Option<i32>) -> String {
    match code {
        Some(code) => format!("código {:?}", Some(code)),
        None => "interrompido por sinal".to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RunnerError {
    /// Programa inexistente no PATH: estado normal para programas opcionais, como o `flatpak`.
    #[error("`{program}` não encontrado")]
    NotFound { program: String },
    #[error("não consegui iniciar `{program}`: {reason}")]
    Spawn { program: String, reason: String },
    #[error("`{program}` terminou com erro ({})", exit_description(*code))]
    Failed { program: String, code: Option<i32> },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falha_com_codigo_diz_o_numero_sem_some() {
        let erro = RunnerError::Failed {
            program: "pacman".into(),
            code: Some(1),
        };
        assert_eq!(erro.to_string(), "`pacman` terminou com erro (código 1)");
    }

    #[test]
    fn falha_sem_codigo_diz_que_foi_interrompido_por_sinal() {
        let erro = RunnerError::Failed {
            program: "pacman".into(),
            code: None,
        };
        assert_eq!(
            erro.to_string(),
            "`pacman` terminou com erro (interrompido por sinal)"
        );
    }
}
