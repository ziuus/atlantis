# Contributing to Atlantis

Thank you for your interest in contributing! This document provides guidelines for contributors.

## Quick Start

1. **Fork** the repository
2. **Clone** your fork: `git clone https://github.com/ziuus/atlantis.git`
3. **Create a branch**: `git checkout -b feature/your-feature-name`
4. **Make changes** and test
5. **Commit**: `git commit -m "feat: add your feature"`
6. **Push**: `git push origin feature/your-feature-name`
7. **Open a Pull Request**

## Development Setup

### Prerequisites

```bash
# Arch Linux
SUDO_ASKPASS="$__hermes_sudo_dir/a" sudo "${__hermes_sudo_o[@]}" pacman -S rust wayland wlroots mesa vulkan-tools

# Ubuntu/Debian
SUDO_ASKPASS="$__hermes_sudo_dir/a" sudo "${__hermes_sudo_o[@]}" apt install rustc cargo wayland-protocols libwayland-dev mesa-vulkan-drivers

# Fedora
SUDO_ASKPASS="$__hermes_sudo_dir/a" sudo "${__hermes_sudo_o[@]}" dnf install rust cargo wayland-devel mesa-vulkan-drivers
```

### Build

```bash
git clone https://github.com/ziuus/atlantis.git
cd atlantis

cargo build --workspace --all-targets
cargo test --workspace
cargo run --release -p atlantis-shell
```

## Code Style

We follow the official Rust style guide. Run `cargo fmt --all` before committing.

### Commit Messages

We use [Conventional Commits](https://www.conventionalcommits.org/):

```bash
# Format
<type>(<scope>): <description>

# Types
feat:     # New feature
fix:      # Bug fix
docs:     # Documentation only
style:    # Code style
refactor: # Code change, no feature/fix
perf:     # Performance improvement
test:     # Adding/updating tests
chore:    # Maintenance

# Examples
feat(ui): add GlassTextField component
fix(renderer): correct chromatic aberration offset
docs(readme): add installation instructions
perf(shader): optimize blur sampling pattern
```

## Pull Request Process

### Before Submitting

- [ ] Code compiles without warnings (`cargo build --workspace --all-targets`)
- [ ] All tests pass (`cargo test --workspace`)
- [ ] Clippy has zero warnings (`cargo clippy --workspace --all-targets -- -D warnings`)
- [ ] Code is formatted (`cargo fmt --all`)
- [ ] Documentation is updated
- [ ] Examples work if applicable

## Code of Conduct

### Our Standards

**Positive behavior:** Being respectful, inclusive, accepting constructive criticism, focusing on what's best for the community, showing empathy.

**Unacceptable behavior:** Harassment, discriminatory language, trolling, insulting comments, public/private harassment, publishing private information, unprofessional conduct.

### Enforcement

Report violations via [GitHub Issues](https://github.com/ziuus/atlantis/issues).

## Getting Help

- 💬 [GitHub Discussions](https://github.com/ziuus/atlantis/discussions)
- 🐛 [Issue Tracker](https://github.com/ziuus/atlantis/issues)

---

Thank you for contributing to Atlantis! 🔱
