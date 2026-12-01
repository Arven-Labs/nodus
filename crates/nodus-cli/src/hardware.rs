//! Leitura do hardware da máquina com `sysinfo` (adaptador; o core só recebe o resultado).

use anyhow::{Context, Result};
use nodus_core::inventory::{Disk, HardwareInfo};
use sysinfo::{Disks, System};

pub fn read_hardware() -> Result<HardwareInfo> {
    let system = System::new_all().context("lendo CPU e memória")?;
    let disks = Disks::new_with_refreshed_list().context("lendo discos")?;
    let disks = disks
        .iter()
        .map(|d| {
            montar_disco(
                &d.name().to_string_lossy(),
                &d.mount_point().to_string_lossy(),
                &d.file_system().to_string_lossy(),
                d.total_space(),
            )
        })
        .collect();
    Ok(HardwareInfo {
        cpu_model: system
            .cpus()
            .first()
            .map(|c| c.brand().to_string())
            .unwrap_or_default(),
        cpu_threads: system.cpus().len(),
        memory_total_bytes: system.total_memory(),
        disks: drop_empty_disks(disks),
    })
}

/// O `sysinfo` entrega o ponto de montagem como o kernel o tem, e o rótulo de um pendrive de terceiros
/// pode trazer um `ESC` (medido: ext4 em loop em `/mnt/rotulo<ESC>[2Jx`). Troca controle por `?`, como
/// o `plain()` do `render.rs`; não recusa o disco, para um rótulo hostil não derrubar o inventário.
fn montar_disco(name: &str, mount_point: &str, file_system: &str, total_bytes: u64) -> Disk {
    Disk {
        name: sem_controle(name),
        mount_point: sem_controle(mount_point),
        file_system: sem_controle(file_system),
        total_bytes,
    }
}

fn sem_controle(texto: &str) -> String {
    texto
        .chars()
        .map(|c| {
            if c.is_control() || !c.is_ascii() {
                '?'
            } else {
                c
            }
        })
        .collect()
}

/// Pseudo-sistemas de arquivos (`/proc`, `/sys`) vêm com tamanho 0; não são discos.
fn drop_empty_disks(disks: Vec<Disk>) -> Vec<Disk> {
    disks.into_iter().filter(|d| d.total_bytes > 0).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nodus_core::inventory::Disk;

    fn disco(mount: &str, total: u64) -> Disk {
        Disk {
            name: "x".into(),
            mount_point: mount.into(),
            file_system: "ext4".into(),
            total_bytes: total,
        }
    }

    #[test]
    fn descarta_discos_de_tamanho_zero_e_mantem_a_ordem() {
        let discos = vec![
            disco("/proc", 0),
            disco("/", 10),
            disco("/sys", 0),
            disco("/home", 20),
        ];
        let mantidos = drop_empty_disks(discos);
        let pontos: Vec<&str> = mantidos.iter().map(|d| d.mount_point.as_str()).collect();
        assert_eq!(pontos, vec!["/", "/home"]);
    }

    #[test]
    fn sem_discos_continua_sem_discos() {
        assert!(drop_empty_disks(vec![]).is_empty());
    }

    // Dado ao vivo da máquina: só invariantes, nunca valores.
    #[test]
    fn leitura_real_tem_invariantes_basicas() {
        let hw = read_hardware().unwrap();
        assert!(hw.cpu_threads >= 1);
        assert!(hw.memory_total_bytes > 0);
        assert!(hw.disks.iter().all(|d| d.total_bytes > 0));
    }

    // --- o `sysinfo` entrega o ESC de um ponto de montagem cru (medido no CI com um ext4 em loop):
    // um pendrive de terceiros não pode mexer no terminal de quem roda o `inventory` ---

    /// ESC, BEL, DEL e o CSI de 8 bits (C1).
    const CONTROLES: [char; 4] = ['\u{1b}', '\u{7}', '\u{7f}', '\u{9b}'];

    fn campo_com_controle(modelo: impl Fn(char) -> Disk, campo: fn(&Disk) -> &str) -> Vec<String> {
        let mut falhas = Vec::new();
        for controle in CONTROLES {
            let valor = campo(&modelo(controle)).to_string();
            if valor.chars().any(char::is_control) {
                falhas.push(format!("{controle:?}: {valor:?}"));
            }
        }
        falhas
    }

    #[test]
    fn ponto_de_montagem_sem_controle() {
        let falhas = campo_com_controle(
            |c| montar_disco("/dev/sdb1", &format!("/run/media/u/{c}rotulo"), "ext4", 1),
            |d| d.mount_point.as_str(),
        );
        assert!(falhas.is_empty(), "{falhas:#?}");
    }

    #[test]
    fn nome_do_disco_sem_controle() {
        let falhas = campo_com_controle(
            |c| montar_disco(&format!("/dev/sd{c}b1"), "/mnt", "ext4", 1),
            |d| d.name.as_str(),
        );
        assert!(falhas.is_empty(), "{falhas:#?}");
    }

    #[test]
    fn sistema_de_arquivos_sem_controle() {
        let falhas = campo_com_controle(
            |c| montar_disco("/dev/sdb1", "/mnt", &format!("ext{c}4"), 1),
            |d| d.file_system.as_str(),
        );
        assert!(falhas.is_empty(), "{falhas:#?}");
    }

    #[test]
    fn controle_vira_interrogacao_e_o_resto_fica() {
        let d = montar_disco("/dev/sdb1", "/run/media/u/\u{1b}[2Jrotulo", "ext4", 1);
        assert_eq!(d.mount_point, "/run/media/u/?[2Jrotulo");
    }

    #[test]
    fn disco_normal_nao_muda() {
        let d = montar_disco("/dev/sda3", "/mnt/açaí", "ext4", 123);
        assert_eq!(
            (
                d.name.as_str(),
                d.mount_point.as_str(),
                d.file_system.as_str()
            ),
            ("/dev/sda3", "/mnt/açaí", "ext4")
        );
        assert_eq!(d.total_bytes, 123);
    }
}
