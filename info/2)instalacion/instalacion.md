---
tab: 2) Instalación
title: Compilación del Workspace Rust
badge: Cargo Workspace
icon: terminal-square
---

### Paso 1: Clonar e inspeccionar workspace Rust

```bash
git clone https://github.com/skrifna4-lab/cora-local.git
cd cora-local/installer
```

### Paso 2: Compilar los binarios en modo Release

```bash
cargo build --release --workspace
```
