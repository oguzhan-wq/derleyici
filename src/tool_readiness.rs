//! Inspect the actual programs selected by profile::make. No process, version
//! probe, package manager, or import of a user's project is allowed here.
use crate::{
    profile::{Plan, Target},
    AppResult,
};
use std::path::Path;

#[derive(Default)]
struct Check {
    missing: Vec<String>,
    advice: &'static str,
}

fn executable(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    meta.is_file()
}

impl Check {
    fn driver(&mut self, path: &Path, name: &str, action: &str) {
        // Built-ins resolve to absolute paths in profile::make. Never
        // accidentally approve a file in Tezgâh's own working directory.
        if !path.is_absolute() || !executable(path) {
            self.missing.push(format!(
                "{name} bulunamadı veya çalıştırılabilir değil: {}. {action}",
                path.display()
            ));
        }
    }
}

fn inspect(root: &Path, plan: &Plan) -> Check {
    let mut check = Check::default();
    let Some(first) = plan.steps.first() else {
        check.missing.push("Derleme komutu eksik.".into());
        return check;
    };
    let driver = &first.program;
    check.advice = match &plan.target {
        Target::Cargo { .. } => {
            check.driver(
                driver,
                "Cargo",
                "Rust kurulumunu ve PATH ayarını kontrol edin.",
            );
            // rustup can select a project toolchain, including its own rustc.
            if first.args.iter().any(|a| a == "--locked") {
                "Rust: Cargo.lock korunacak. Araç zincirinin sürümü ve bağımlılıklar henüz doğrulanmadı."
            } else {
                "Rust: Cargo gerekirse bağımlılıkları indirip Cargo.lock oluşturabilir. Araç zinciri henüz doğrulanmadı."
            }
        }
        Target::Go { .. } => {
            check.driver(
                driver,
                "Go",
                "Go 1.18+ kurulumunu ve PATH ayarını kontrol edin.",
            );
            "Go: go.mod ile uyumlu yerel sürüm gerekir. Tezgâh Go sürümünü kendiliğinden değiştirmez."
        }
        Target::CMake { ninja, ccache, .. } => {
            check.driver(
                driver,
                "CMake",
                "CMake 3.15+ kurulumunu ve PATH ayarını kontrol edin.",
            );
            // Only inspect explicitly selected helpers. CMake may use a
            // toolchain file or Visual Studio with no compiler on PATH.
            for (active, prefix, name, action) in [
                (
                    *ninja,
                    "-DCMAKE_MAKE_PROGRAM:FILEPATH=",
                    "Ninja",
                    "Ninja kurulumunu kontrol edin veya cmake_generator ayarını kaldırın.",
                ),
                (
                    *ccache,
                    "-DCMAKE_C_COMPILER_LAUNCHER:FILEPATH=",
                    "ccache",
                    "ccache kurulumunu kontrol edin veya önbellek seçeneğini kapatın.",
                ),
            ] {
                if active {
                    if let Some(path) = first.args.iter().find_map(|a| a.strip_prefix(prefix)) {
                        check.driver(Path::new(path), name, action);
                    }
                }
            }
            "CMake 3.15+ gerekir. C/C++ derleyicisi ile üreticinin uyumluluğu yapılandırmada belli olur."
        }
        Target::Sea { .. } => {
            // The final --build-sea step always uses Node. The first
            // step may instead invoke a native esbuild on Unix.
            let node = &plan.steps.last().unwrap().program;
            check.driver(
                node,
                "Node.js",
                "Node.js 25.5+ kurulumunu ve PATH ayarını kontrol edin.",
            );
            if first.args.iter().any(|s| s == "--bundle") {
                let action = "Projedeki yerel esbuild paketini kontrol edin.";
                if driver != node {
                    check.driver(driver, "esbuild", action);
                } else if !root.join("node_modules/esbuild/bin/esbuild").is_file() {
                    // A JavaScript launcher does not need execute permission.
                    check.missing.push(format!("esbuild bulunamadı. {action}"));
                }
            }
            "Node.js 25.5+ ve --build-sea desteği gerekir. Sürüm doğrulanmadı; npm paketleri kurulmaz."
        }
        Target::Custom(_) => {
            // A bare custom command is resolved by the OS (e.g. system
            // utilities on Windows); do not invent a PATH-only failure.
            if !driver.is_absolute() {
                check.advice = "Özel komutun yerini işletim sistemi derleme sırasında belirler. tezgah.json içindeki command ve args değerlerini kontrol edin.";
                return check;
            }
            #[cfg(windows)]
            if driver.to_string_lossy().starts_with(r"\\")
                || driver.to_string_lossy().starts_with("//")
            {
                check.advice =
                    "Özel komutun ağ yolu önceden açılmadı; konumunu derlemeden önce kontrol edin.";
                return check;
            }
            if !(cfg!(windows)
                && driver.extension().is_none()
                && executable(&driver.with_extension("exe")))
            {
                check.driver(
                    driver,
                    "Özel komut",
                    "tezgah.json içindeki command yolunu kontrol edin.",
                );
            }
            "Özel komut: bağımlılıkları komutun kendisi yönetir. Tezgâh komutu değiştirmez."
        }
        Target::Python { .. } | Target::Android { .. } => "",
    };
    check
}

pub fn preview(root: &Path, plan: &Plan) -> Vec<String> {
    let check = inspect(root, plan);
    if !check.missing.is_empty() {
        return check.missing;
    }
    if check.advice.is_empty() {
        return vec![];
    }
    vec![format!("Ön kontrol: {}", check.advice)]
}

pub fn require_for_build(root: &Path, plan: &Plan) -> AppResult<()> {
    let check = inspect(root, plan);
    if check.missing.is_empty() {
        Ok(())
    } else {
        Err(check.missing.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{Mode, Step};
    use std::{env, path::PathBuf};

    fn plan(target: Target, program: PathBuf) -> Plan {
        Plan {
            mode: Mode::Standard,
            label: "test",
            steps: vec![Step {
                program,
                args: vec![],
            }],
            target,
        }
    }

    fn sea() -> Target {
        Target::Sea {
            out: PathBuf::new(),
            main: PathBuf::new(),
            config: PathBuf::new(),
        }
    }

    #[test]
    fn unresolved_builtins_give_an_action_not_a_false_success() {
        let root = env::temp_dir();
        for (target, hint) in [
            (
                Target::Cargo {
                    quick_dir: None,
                    batch_dir: None,
                },
                "Rust",
            ),
            (
                Target::Go {
                    out: PathBuf::new(),
                    manifest: PathBuf::new(),
                    workers: "1".into(),
                },
                "1.18+",
            ),
            (sea(), "25.5+"),
        ] {
            let p = plan(target, "unresolved".into());
            let err = require_for_build(&root, &p).unwrap_err();
            assert!(err.contains(hint) && err.contains("PATH"));
            assert_eq!(preview(&root, &p), vec![err]);
        }
    }

    #[test]
    fn cmake_requires_selected_helpers_not_a_specific_compiler_on_path() {
        let root = env::temp_dir();
        let mut p = plan(
            Target::CMake {
                bin: None,
                run_id: String::new(),
                build: "out",
                configuration: "Release",
                ninja: true,
                ccache: true,
            },
            env::current_exe().unwrap(),
        );
        let absent = p.steps[0].program.join("missing");
        p.steps[0].args = ["CMAKE_MAKE_PROGRAM", "CMAKE_C_COMPILER_LAUNCHER"]
            .map(|key| format!("-D{key}:FILEPATH={}", absent.display()))
            .to_vec();
        let errors = preview(&root, &p);
        assert_eq!(errors.len(), 2);
        assert!(errors[0].contains("Ninja") && errors[1].contains("ccache"));
        if let Target::CMake { ninja, ccache, .. } = &mut p.target {
            *ninja = false;
            *ccache = false;
        }
        require_for_build(&root, &p).unwrap();
    }

    #[test]
    fn sea_checks_node_and_only_the_planned_bundler() {
        let root = env::current_exe().unwrap();
        let mut p = plan(sea(), root.clone());
        require_for_build(&root, &p).unwrap();
        p.steps.insert(
            0,
            Step {
                program: root.join("missing"),
                args: vec!["--bundle".into()],
            },
        );
        assert!(require_for_build(&root, &p)
            .unwrap_err()
            .contains("esbuild"));
        p.steps[0].program = root.clone();
        assert!(require_for_build(&root, &p)
            .unwrap_err()
            .contains("esbuild"));
        p.steps[1].program = "node".into();
        let err = require_for_build(&root, &p).unwrap_err();
        assert!(err.contains("Node.js") && !err.contains("esbuild"));
    }

    #[test]
    fn custom_names_are_os_resolved_but_fixed_paths_must_exist() {
        let root = env::temp_dir();
        let mut p = plan(Target::Custom(vec![]), "command".into());
        require_for_build(&root, &p).unwrap();
        p.steps[0].program = crate::native_path(env::current_exe().unwrap()).join("absent");
        assert!(require_for_build(&root, &p)
            .unwrap_err()
            .contains("command"));
    }

    #[cfg(unix)]
    #[test]
    fn checks_execute_bits_without_running_or_writing() {
        use std::{fs, os::unix::fs::PermissionsExt};
        let root = env::temp_dir().join(format!("tezgah-passive-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let driver = root.join("cargo");
        fs::write(&driver, "#!/bin/sh\ntouch \"$0.started\"\n").unwrap();
        let mut p = plan(
            Target::Cargo {
                quick_dir: None,
                batch_dir: None,
            },
            driver.clone(),
        );
        p.steps[0].args.push("--locked".into());
        fs::set_permissions(&driver, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(require_for_build(&root, &p).is_err());
        fs::set_permissions(&driver, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(preview(&root, &p)[0].contains("Cargo.lock"));
        require_for_build(&root, &p).unwrap();
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        fs::remove_file(driver).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
