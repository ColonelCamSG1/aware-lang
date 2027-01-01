use std::collections::{BTreeSet, HashMap, HashSet};
use std::env;
use std::fmt::{self, Write as _};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{self, Command};

use crate::parser::{
    ArrayLen, AssignOp, BinaryOp, Block, ComponentDecl, ConstDecl, ElseBranch, EnumDecl, Expr,
    ExternFnDecl, FnDecl, ForallParam, Item, ParamMode, Program, Stmt, StructDecl, TryPolicy, Type,
    UnaryOp,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodegenError {
    pub message: String,
}

impl fmt::Display for CodegenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "codegen error: {}", self.message)
    }
}

impl std::error::Error for CodegenError {}

/// Compilation target platform supported by Stage 4.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetPlatform {
    LinuxX86_64,
    WindowsX86_64,
}

impl TargetPlatform {
    pub fn parse(value: &str) -> Result<Self, CodegenError> {
        match value.to_ascii_lowercase().as_str() {
            "linux" | "x86_64-linux" => Ok(TargetPlatform::LinuxX86_64),
            "windows" | "win64" | "x86_64-windows" => Ok(TargetPlatform::WindowsX86_64),
            other => Err(CodegenError {
                message: format!(
                    "unsupported target '{other}' (expected 'linux' or 'windows')"
                ),
            }),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TargetPlatform::LinuxX86_64 => "x86_64 Linux",
            TargetPlatform::WindowsX86_64 => "x86_64 Windows",
        }
    }

    pub fn normalize_output_path(self, path: PathBuf) -> PathBuf {
        match self {
            TargetPlatform::LinuxX86_64 => path,
            TargetPlatform::WindowsX86_64 => {
                let has_exe = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("exe"));
                if has_exe {
                    path
                } else {
                    let mut os = path.into_os_string();
                    os.push(".exe");
                    PathBuf::from(os)
                }
            }
        }
    }
}

/// Generates a standalone, deterministic C11 translation unit from an audited
/// Aware `Program` and its verified `/os_bridge/` modules.
#[cfg_attr(not(test), allow(dead_code))]
pub fn generate_c(
    program: &Program,
    bridge_modules: &[(String, Program)],
    target: TargetPlatform,
) -> Result<String, CodegenError> {
    generate_c_with_file("<input>.aware", program, bridge_modules, target)
}

/// Same as `generate_c`, embedding `source_file` for runtime `Str<N>` and `brief` overflow logs.
#[cfg_attr(not(test), allow(dead_code))]
pub fn generate_c_with_file(
    source_file: &str,
    program: &Program,
    bridge_modules: &[(String, Program)],
    target: TargetPlatform,
) -> Result<String, CodegenError> {
    generate_c_with_files(source_file, &HashMap::new(), program, bridge_modules, target)
}

/// Same as `generate_c_with_file`, additionally embedding each imported function's
/// original source file path (`fn_source_files`) so runtime diagnostics report the
/// exact imported module path instead of the entry file.
#[cfg_attr(not(test), allow(dead_code))]
pub fn generate_c_with_files(
    source_file: &str,
    fn_source_files: &HashMap<String, String>,
    program: &Program,
    bridge_modules: &[(String, Program)],
    target: TargetPlatform,
) -> Result<String, CodegenError> {
    generate_c_with_options(
        source_file,
        fn_source_files,
        program,
        bridge_modules,
        target,
        None,
    )
}

/// Same as `generate_c_with_files`, additionally forwarding an optional CLI `--seed=<u64>`
/// for deterministic property-based tests (`forall`).
pub fn generate_c_with_options(
    source_file: &str,
    fn_source_files: &HashMap<String, String>,
    program: &Program,
    bridge_modules: &[(String, Program)],
    target: TargetPlatform,
    prop_seed: Option<u64>,
) -> Result<String, CodegenError> {
    let mut cg = CGenerator::new(
        source_file,
        fn_source_files,
        program,
        bridge_modules,
        target,
        prop_seed,
    );
    cg.emit_translation_unit()?;
    Ok(cg.out)
}

/// Hardware 3D graphics backend selected for `os_bridge/gfx3d.aware`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Gfx3dBackend {
    #[default]
    OpenGl,
    Vulkan,
}

impl Gfx3dBackend {
    pub fn parse(value: &str) -> Result<Self, CodegenError> {
        match value.to_ascii_lowercase().as_str() {
            "opengl" | "gl" => Ok(Gfx3dBackend::OpenGl),
            "vulkan" | "vk" => Ok(Gfx3dBackend::Vulkan),
            other => Err(CodegenError {
                message: format!(
                    "unsupported --gfx3d backend '{other}' (expected 'opengl' or 'vulkan')"
                ),
            }),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Gfx3dBackend::OpenGl => "OpenGL 4.6 Core",
            Gfx3dBackend::Vulkan => "Vulkan 1.4",
        }
    }

    pub fn bridge_c_filename(self) -> &'static str {
        match self {
            Gfx3dBackend::OpenGl => "gfx3d_gl_bridge.c",
            Gfx3dBackend::Vulkan => "gfx3d_vk_bridge.c",
        }
    }
}

/// Additional native build inputs and linker options for Stage 4 C11 linking.
#[derive(Debug, Clone, Default)]
pub struct BuildOptions {
    pub extra_c_sources: Vec<PathBuf>,
    pub extra_include_dirs: Vec<PathBuf>,
    pub extra_link_flags: Vec<String>,
    pub requires_sdl3: bool,
    pub requires_gfx3d: bool,
    pub requires_net: bool,
    pub gfx3d_backend: Gfx3dBackend,
    pub sdl3_dll_path: Option<PathBuf>,
}

/// Populates Windows SDL3 cross-compilation include/lib/flag/DLL options from
/// `<project_root>/os_bridge/win32/` when targeting `x86_64` Windows.
pub fn configure_windows_sdl3_options(project_root: Option<&Path>, opts: &mut BuildOptions) {
    if let Some(root) = project_root {
        let win32_dir = root.join("os_bridge").join("win32");
        let inc_dir = win32_dir.join("include");
        let lib_dir = win32_dir.join("lib");
        let dll_path = win32_dir.join("bin").join("SDL3.dll");

        if inc_dir.is_dir() && !opts.extra_include_dirs.contains(&inc_dir) {
            opts.extra_include_dirs.push(inc_dir);
        }
        if lib_dir.is_dir() {
            let lflag = format!("-L{}", lib_dir.display());
            if !opts.extra_link_flags.contains(&lflag) {
                opts.extra_link_flags.push(lflag);
            }
        }
        if dll_path.is_file() {
            opts.sdl3_dll_path = Some(dll_path);
        }
    }

    if !opts
        .extra_link_flags
        .iter()
        .any(|f| f == "-lSDL3" || f.eq_ignore_ascii_case("-lsdl3"))
    {
        opts.extra_link_flags.push("-lSDL3".to_string());
    }
    if !opts.extra_link_flags.iter().any(|f| f == "-mwindows") {
        opts.extra_link_flags.push("-mwindows".to_string());
    }
}

/// Checks whether a program requires the SDL3 bridge and `-lSDL3`.
pub fn program_uses_sdl3(
    program: &Program,
    imported_files: &[String],
    bridge_modules: &[(String, Program)],
    extra_link_flags: &[String],
) -> bool {
    if extra_link_flags
        .iter()
        .any(|f| f == "-lSDL3" || f.eq_ignore_ascii_case("-lsdl3"))
    {
        return true;
    }
    if imported_files.iter().any(|p| p == "os_bridge/sdl3.aware") {
        return true;
    }

    let mut sdl_symbols: HashSet<String> = HashSet::new();
    for (bpath, bprog) in bridge_modules {
        if bpath == "os_bridge/sdl3.aware" {
            for item in &bprog.items {
                match item {
                    Item::Fn(f) => {
                        sdl_symbols.insert(f.name.clone());
                    }
                    Item::ExternFn(e) => {
                        sdl_symbols.insert(e.name.clone());
                    }
                    _ => {}
                }
            }
        }
    }
    if sdl_symbols.is_empty() {
        return false;
    }

    let mut used = false;
    for item in &program.items {
        if let Item::Fn(f) = item {
            if block_calls_any(&f.body, &sdl_symbols) {
                used = true;
                break;
            }
        }
    }
    used
}

/// Checks whether a program requires the 3D graphics bridge (`os_bridge/gfx3d.aware`).
pub fn program_uses_gfx3d(
    program: &Program,
    imported_files: &[String],
    bridge_modules: &[(String, Program)],
    extra_link_flags: &[String],
) -> bool {
    if extra_link_flags.iter().any(|f| {
        f == "-lGL"
            || f.eq_ignore_ascii_case("-lopengl32")
            || f == "-lvulkan"
            || f.eq_ignore_ascii_case("-lvulkan-1")
    }) {
        return true;
    }
    if imported_files.iter().any(|p| p == "os_bridge/gfx3d.aware") {
        return true;
    }

    let mut gfx_symbols: HashSet<String> = HashSet::new();
    for (bpath, bprog) in bridge_modules {
        if bpath == "os_bridge/gfx3d.aware" {
            for item in &bprog.items {
                match item {
                    Item::Fn(f) => {
                        gfx_symbols.insert(f.name.clone());
                    }
                    Item::ExternFn(e) => {
                        gfx_symbols.insert(e.name.clone());
                    }
                    _ => {}
                }
            }
        }
    }
    if gfx_symbols.is_empty() {
        return false;
    }

    for item in &program.items {
        if let Item::Fn(f) = item {
            if block_calls_any(&f.body, &gfx_symbols) {
                return true;
            }
        }
    }
    false
}

/// Checks whether a program requires the standalone audio bridge (`os_bridge/audio.aware`).
pub fn program_uses_audio(
    program: &Program,
    imported_files: &[String],
    bridge_modules: &[(String, Program)],
) -> bool {
    if imported_files.iter().any(|p| p == "os_bridge/audio.aware") {
        return true;
    }

    let mut audio_symbols: HashSet<String> = HashSet::new();
    for (bpath, bprog) in bridge_modules {
        if bpath == "os_bridge/audio.aware" {
            for item in &bprog.items {
                match item {
                    Item::Fn(f) => {
                        audio_symbols.insert(f.name.clone());
                    }
                    Item::ExternFn(e) => {
                        audio_symbols.insert(e.name.clone());
                    }
                    _ => {}
                }
            }
        }
    }
    if audio_symbols.is_empty() {
        return false;
    }

    for item in &program.items {
        if let Item::Fn(f) = item {
            if block_calls_any(&f.body, &audio_symbols) {
                return true;
            }
        }
    }
    false
}

/// Checks whether a program requires the standalone UDP networking bridge (`os_bridge/net.aware`).
pub fn program_uses_net(
    program: &Program,
    imported_files: &[String],
    bridge_modules: &[(String, Program)],
) -> bool {
    if imported_files.iter().any(|p| p == "os_bridge/net.aware") {
        return true;
    }

    let mut net_symbols: HashSet<String> = HashSet::new();
    for (bpath, bprog) in bridge_modules {
        if bpath == "os_bridge/net.aware" {
            for item in &bprog.items {
                match item {
                    Item::Fn(f) => {
                        net_symbols.insert(f.name.clone());
                    }
                    Item::ExternFn(e) => {
                        net_symbols.insert(e.name.clone());
                    }
                    _ => {}
                }
            }
        }
    }
    if net_symbols.is_empty() {
        return false;
    }

    for item in &program.items {
        if let Item::Fn(f) = item {
            if block_calls_any(&f.body, &net_symbols) {
                return true;
            }
        }
    }
    false
}

/// Discovered native assets for an imported drop-in user extension (`ext/<name>/`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserExtensionSpec {
    pub name: String,
    pub dir: PathBuf,
    pub c_sources: Vec<PathBuf>,
    pub static_libs: Vec<PathBuf>,
    pub extra_flags: Vec<String>,
}

/// Parses an extension's optional `flags.txt`, stripping `#` comments and blank lines.
pub fn parse_ext_flags_txt(content: &str) -> Vec<String> {
    let mut flags = Vec::new();
    for raw_line in content.lines() {
        let stripped = raw_line.split('#').next().unwrap_or("").trim();
        if stripped.is_empty() {
            continue;
        }
        for tok in stripped.split_whitespace() {
            flags.push(tok.to_string());
        }
    }
    flags
}

/// Inspects `imported_files` for any `ext/<name>/<name>.aware` user extensions and collects
/// their C11 sources (`*.c`), optional prebuilt static libraries (`lib*.a`, `*.lib`),
/// and optional `flags.txt` arguments in deterministic sorted order.
pub fn collect_imported_extensions(
    project_root: Option<&Path>,
    imported_files: &[String],
) -> Result<Vec<UserExtensionSpec>, CodegenError> {
    let mut ext_names: BTreeSet<String> = BTreeSet::new();
    for rel in imported_files {
        if let Some(name) = crate::audit::ext_name_from_aware_path(rel) {
            ext_names.insert(name.to_string());
        }
    }
    if ext_names.is_empty() {
        return Ok(Vec::new());
    }

    let base_root = project_root.unwrap_or_else(|| Path::new("."));
    let mut specs = Vec::new();

    for name in ext_names {
        let dir = base_root.join("ext").join(&name);
        if !dir.is_dir() {
            return Err(CodegenError {
                message: format!(
                    "imported user extension directory '{}' does not exist",
                    dir.display()
                ),
            });
        }

        let entries = fs::read_dir(&dir).map_err(|err| CodegenError {
            message: format!(
                "failed to read user extension directory '{}': {err}",
                dir.display()
            ),
        })?;

        let mut c_sources = Vec::new();
        let mut static_libs = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if fname.ends_with(".c") {
                c_sources.push(path);
            } else if (fname.starts_with("lib") && fname.ends_with(".a")) || fname.ends_with(".lib")
            {
                static_libs.push(path);
            }
        }
        c_sources.sort();
        static_libs.sort();

        let flags_path = dir.join("flags.txt");
        let extra_flags = if flags_path.is_file() {
            let txt = fs::read_to_string(&flags_path).map_err(|err| CodegenError {
                message: format!(
                    "failed to read extension flags '{}': {err}",
                    flags_path.display()
                ),
            })?;
            parse_ext_flags_txt(&txt)
        } else {
            Vec::new()
        };

        specs.push(UserExtensionSpec {
            name,
            dir,
            c_sources,
            static_libs,
            extra_flags,
        });
    }

    Ok(specs)
}

fn block_calls_any(block: &Block, symbols: &HashSet<String>) -> bool {
    block.stmts.iter().any(|s| stmt_calls_any(s, symbols))
}

fn stmt_calls_any(stmt: &Stmt, symbols: &HashSet<String>) -> bool {
    match stmt {
        Stmt::Let { value, .. } => expr_calls_any(value, symbols),
        Stmt::Assign { target, value, .. } => {
            expr_calls_any(target, symbols) || expr_calls_any(value, symbols)
        }
        Stmt::IfAlive {
            target,
            then_branch,
            else_branch,
            ..
        } => {
            expr_calls_any(target, symbols)
                || block_calls_any(then_branch, symbols)
                || block_calls_any(else_branch, symbols)
        }
        Stmt::If {
            condition,
            then_branch,
            else_branch,
            ..
        } => {
            expr_calls_any(condition, symbols)
                || block_calls_any(then_branch, symbols)
                || else_branch.as_ref().is_some_and(|eb| match eb {
                    ElseBranch::Block(b) => block_calls_any(b, symbols),
                    ElseBranch::If(nested) => stmt_calls_any(nested, symbols),
                })
        }
        Stmt::While {
            condition, body, ..
        } => expr_calls_any(condition, symbols) || block_calls_any(body, symbols),
        Stmt::ForRange {
            start, end, body, ..
        }
        | Stmt::ParallelFor {
            start, end, body, ..
        } => {
            expr_calls_any(start, symbols)
                || expr_calls_any(end, symbols)
                || block_calls_any(body, symbols)
        }
        Stmt::Match {
            scrutinee, arms, ..
        } => {
            expr_calls_any(scrutinee, symbols)
                || arms.iter().any(|a| block_calls_any(&a.body, symbols))
        }
        Stmt::TryCatch {
            try_block,
            catch_block,
            ..
        } => {
            block_calls_any(try_block, symbols)
                || catch_block
                    .as_ref()
                    .is_some_and(|cb| block_calls_any(cb, symbols))
        }
        Stmt::Brief { body, .. } | Stmt::Loan { body, .. } => block_calls_any(body, symbols),
        Stmt::Mock { bindings, body, .. } => {
            bindings
                .iter()
                .any(|b| symbols.contains(&b.bridge_fn) || symbols.contains(&b.stub_fn))
                || block_calls_any(body, symbols)
        }
        Stmt::Forall { body, .. } => block_calls_any(body, symbols),
        Stmt::Return { value, .. } => value.as_ref().is_some_and(|e| expr_calls_any(e, symbols)),
        Stmt::Break { .. } | Stmt::Continue { .. } => false,
        Stmt::Fail { message, .. } => message.as_ref().is_some_and(|e| expr_calls_any(e, symbols)),
        Stmt::Expr { expr, .. } => expr_calls_any(expr, symbols),
    }
}

fn expr_calls_any(expr: &Expr, symbols: &HashSet<String>) -> bool {
    match expr {
        Expr::Call { callee, args, .. } => {
            if let Expr::Ident(name, _) = callee.as_ref() {
                if symbols.contains(name) {
                    return true;
                }
            } else if expr_calls_any(callee, symbols) {
                return true;
            }
            args.iter().any(|a| expr_calls_any(a, symbols))
        }
        Expr::FieldAccess { object, .. }
        | Expr::Unary {
            operand: object, ..
        }
        | Expr::Cast { expr: object, .. }
        | Expr::Alive { target: object, .. } => expr_calls_any(object, symbols),
        Expr::Index { object, index, .. } => {
            expr_calls_any(object, symbols) || expr_calls_any(index, symbols)
        }
        Expr::Binary { left, right, .. } => {
            expr_calls_any(left, symbols) || expr_calls_any(right, symbols)
        }
        Expr::ArrayLit { elements, .. } => elements.iter().any(|e| expr_calls_any(e, symbols)),
        Expr::ArrayRepeat { value, .. } | Expr::StrFrom { value, .. } => {
            expr_calls_any(value, symbols)
        }
        Expr::StructLit { fields, .. } => fields.iter().any(|(_, v, _)| expr_calls_any(v, symbols)),
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StringLit(_, _)
        | Expr::Ident(_, _)
        | Expr::Path { .. }
        | Expr::ListNew { .. } => false,
    }
}

/// Writes generated C11 to `emit_c_path` (if provided) or a temporary `.c` file
/// and compiles it into a native executable for `target` via `gcc`/`clang`/`cc`
/// (Linux) or `x86_64-w64-mingw32-gcc` (Windows).
#[cfg(test)]
pub fn compile_c_to_binary(
    c_source: &str,
    output_binary: &Path,
    emit_c_path: Option<&Path>,
    target: TargetPlatform,
) -> Result<String, CodegenError> {
    compile_c_to_binary_with_options(
        c_source,
        output_binary,
        emit_c_path,
        target,
        &BuildOptions::default(),
    )
}

/// Same as `compile_c_to_binary`, with support for extra C bridge source files,
/// include paths, linker flags (such as `-lSDL3`), and pre-flight dependency checks.
pub fn compile_c_to_binary_with_options(
    c_source: &str,
    output_binary: &Path,
    emit_c_path: Option<&Path>,
    target: TargetPlatform,
    options: &BuildOptions,
) -> Result<String, CodegenError> {
    let cc = find_c_compiler(target)?;

    let needs_gfx3d = options.requires_gfx3d
        || options.extra_link_flags.iter().any(|f| {
            f == "-lGL"
                || f.eq_ignore_ascii_case("-lopengl32")
                || f == "-lvulkan"
                || f.eq_ignore_ascii_case("-lvulkan-1")
        });
    let needs_sdl3 = options.requires_sdl3
        || needs_gfx3d
        || options
            .extra_link_flags
            .iter()
            .any(|f| f == "-lSDL3" || f.eq_ignore_ascii_case("-lsdl3"));
    let sdl3_pkg_flags = if needs_sdl3 {
        check_sdl3_available(
            &cc,
            target,
            &options.extra_include_dirs,
            &options.extra_link_flags,
        )?
    } else {
        Vec::new()
    };
    let vulkan_pkg_flags = if needs_gfx3d && options.gfx3d_backend == Gfx3dBackend::Vulkan {
        check_vulkan_available(
            &cc,
            target,
            &options.extra_include_dirs,
            &options.extra_link_flags,
        )?
    } else {
        Vec::new()
    };

    let (c_path, should_cleanup) = match emit_c_path {
        Some(path) => (path.to_path_buf(), false),
        None => {
            let stem = output_binary
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("aware_out");
            let pid = process::id();
            let tmp = env::temp_dir().join(format!("awarec_{pid}_{stem}.c"));
            (tmp, true)
        }
    };

    if let Some(parent) = c_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|err| CodegenError {
                message: format!(
                    "failed to create directory '{}': {err}",
                    parent.display()
                ),
            })?;
        }
    }

    fs::write(&c_path, c_source).map_err(|err| CodegenError {
        message: format!("failed to write C file '{}': {err}", c_path.display()),
    })?;

    if let Some(parent) = output_binary.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|err| CodegenError {
                message: format!(
                    "failed to create output directory '{}': {err}",
                    parent.display()
                ),
            })?;
        }
    }

    let mut cmd = Command::new(&cc);
    cmd.arg("-std=c11")
        .arg("-O2")
        .arg("-fwrapv")
        .arg("-Wall")
        .arg("-Wextra");

    for inc in &options.extra_include_dirs {
        cmd.arg("-I").arg(inc);
    }

    // Separate compile flags (-I, -D, etc.) before sources and link flags after sources.
    let mut pre_flags: Vec<String> = Vec::new();
    let mut post_flags: Vec<String> = Vec::new();
    for flag in sdl3_pkg_flags
        .iter()
        .chain(vulkan_pkg_flags.iter())
        .chain(options.extra_link_flags.iter())
    {
        if flag.starts_with("-I") || flag.starts_with("-D") || flag == "-nostdinc" {
            if !pre_flags.contains(flag) {
                pre_flags.push(flag.clone());
            }
        } else if !post_flags.contains(flag) {
            post_flags.push(flag.clone());
        }
    }
    if needs_sdl3
        && !post_flags
            .iter()
            .any(|f| f == "-lSDL3" || f.eq_ignore_ascii_case("-lsdl3"))
    {
        post_flags.push("-lSDL3".to_string());
    }
    if needs_gfx3d {
        let gfx_flag = match (options.gfx3d_backend, target) {
            (Gfx3dBackend::OpenGl, TargetPlatform::LinuxX86_64) => "-lGL",
            (Gfx3dBackend::OpenGl, TargetPlatform::WindowsX86_64) => "-lopengl32",
            (Gfx3dBackend::Vulkan, TargetPlatform::LinuxX86_64) => "-lvulkan",
            (Gfx3dBackend::Vulkan, TargetPlatform::WindowsX86_64) => "-lvulkan-1",
        };
        if !post_flags
            .iter()
            .any(|f| f == gfx_flag || f.eq_ignore_ascii_case(gfx_flag))
        {
            post_flags.push(gfx_flag.to_string());
        }
    }
    if needs_sdl3
        && target == TargetPlatform::WindowsX86_64
        && !post_flags.iter().any(|f| f == "-mwindows")
    {
        post_flags.push("-mwindows".to_string());
    }
    if options.requires_net
        && target == TargetPlatform::WindowsX86_64
        && !post_flags
            .iter()
            .any(|f| f == "-lws2_32" || f.eq_ignore_ascii_case("-lws2_32"))
    {
        post_flags.push("-lws2_32".to_string());
    }

    let needs_pthread = c_source.contains("AWARE_USES_PTHREAD");
    if needs_pthread && target == TargetPlatform::LinuxX86_64 {
        if !pre_flags.iter().any(|f| f == "-pthread") {
            pre_flags.push("-pthread".to_string());
        }
        if !post_flags.iter().any(|f| f == "-pthread") {
            post_flags.push("-pthread".to_string());
        }
    }

    for f in &pre_flags {
        cmd.arg(f);
    }

    cmd.arg("-o").arg(output_binary).arg(&c_path);
    for src in &options.extra_c_sources {
        cmd.arg(src);
    }

    for f in &post_flags {
        cmd.arg(f);
    }
    cmd.arg("-lm");

    let output = cmd.output().map_err(|err| CodegenError {
        message: format!("failed to invoke C compiler '{cc}': {err}"),
    })?;

    if should_cleanup {
        let _ = fs::remove_file(&c_path);
    }

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(CodegenError {
            message: format!(
                "C compiler '{cc}' failed with status {}:\n{}",
                output.status,
                stderr.trim()
            ),
        });
    }

    // For Windows SDL3 builds, automatically deploy SDL3.dll next to the output .exe.
    if target == TargetPlatform::WindowsX86_64 && needs_sdl3 {
        if let Some(dll_src) = &options.sdl3_dll_path {
            if dll_src.is_file() {
                let out_dir = match output_binary.parent() {
                    Some(p) if !p.as_os_str().is_empty() => p,
                    _ => Path::new("."),
                };
                let dll_dst = out_dir.join("SDL3.dll");
                if dll_dst != *dll_src {
                    fs::copy(dll_src, &dll_dst).map_err(|err| CodegenError {
                        message: format!(
                            "failed to copy '{}' to '{}': {err}",
                            dll_src.display(),
                            dll_dst.display()
                        ),
                    })?;
                }
            }
        }
    }

    Ok(cc)
}

/// Pre-flight check confirming SDL3 headers (`<SDL3/SDL.h>`) and linkable `libSDL3`
/// exist before invoking `gcc` on the user's program. Returns discovered pkg-config
/// flags (if any) or a clear, actionable installation error.
pub fn check_sdl3_available(
    cc: &str,
    target: TargetPlatform,
    include_dirs: &[PathBuf],
    extra_flags: &[String],
) -> Result<Vec<String>, CodegenError> {
    let mut pkg_flags: Vec<String> = Vec::new();
    if target == TargetPlatform::LinuxX86_64 && !extra_flags.iter().any(|f| f == "-nostdinc") {
        if let Ok(out) = Command::new("pkg-config")
            .args(["--cflags", "--libs", "sdl3"])
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                pkg_flags.extend(text.split_whitespace().map(ToString::to_string));
            }
        }
    }

    static PROBE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let pid = process::id();
    let seq = PROBE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let probe_c = env::temp_dir().join(format!("awarec_sdl3_probe_{pid}_{seq}.c"));
    let probe_out = env::temp_dir().join(format!("awarec_sdl3_probe_{pid}_{seq}.out"));
    let probe_src = "#include <SDL3/SDL.h>\nint main(void) { (void)SDL_GetVersion(); return 0; }\n";
    fs::write(&probe_c, probe_src).map_err(|err| CodegenError {
        message: format!("failed to write SDL3 dependency probe: {err}"),
    })?;

    let mut cmd = Command::new(cc);
    cmd.arg("-std=c11");
    for inc in include_dirs {
        cmd.arg("-I").arg(inc);
    }
    let mut link_tail: Vec<String> = Vec::new();
    for flag in pkg_flags.iter().chain(extra_flags.iter()) {
        if flag.starts_with("-I") || flag.starts_with("-D") || flag == "-nostdinc" {
            cmd.arg(flag);
        } else if flag != "-mwindows" {
            link_tail.push(flag.clone());
        }
    }
    cmd.arg(&probe_c).arg("-o").arg(&probe_out);
    for f in &link_tail {
        cmd.arg(f);
    }
    if !link_tail
        .iter()
        .any(|f| f == "-lSDL3" || f.eq_ignore_ascii_case("-lsdl3"))
    {
        cmd.arg("-lSDL3");
    }

    let probe_res = cmd.output();
    let _ = fs::remove_file(&probe_c);
    let _ = fs::remove_file(&probe_out);

    match probe_res {
        Ok(out) if out.status.success() => Ok(pkg_flags),
        _ => Err(missing_sdl3_error(target)),
    }
}

fn missing_sdl3_error(target: TargetPlatform) -> CodegenError {
    let msg = match target {
        TargetPlatform::LinuxX86_64 => {
            "Missing SDL3 development library: install `SDL3-devel` on Fedora (`sudo dnf install SDL3-devel`) or `libsdl3-dev` on Debian/Ubuntu (`sudo apt install libsdl3-dev`)"
        }
        TargetPlatform::WindowsX86_64 => {
            "Missing SDL3 development library for Windows cross-compilation: install MinGW SDL3 development headers/libs and pass `-I<include_dir> -L<lib_dir> -lSDL3`"
        }
    };
    CodegenError {
        message: msg.to_string(),
    }
}

/// Pre-flight check confirming Vulkan headers (`<vulkan/vulkan.h>`) and linkable
/// `libvulkan` exist when compiling with `--gfx3d=vulkan`.
pub fn check_vulkan_available(
    cc: &str,
    target: TargetPlatform,
    include_dirs: &[PathBuf],
    extra_flags: &[String],
) -> Result<Vec<String>, CodegenError> {
    let mut pkg_flags: Vec<String> = Vec::new();
    if target == TargetPlatform::LinuxX86_64 && !extra_flags.iter().any(|f| f == "-nostdinc") {
        if let Ok(out) = Command::new("pkg-config")
            .args(["--cflags", "--libs", "vulkan"])
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                pkg_flags.extend(text.split_whitespace().map(ToString::to_string));
            }
        }
    }

    static VK_PROBE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let pid = process::id();
    let seq = VK_PROBE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let probe_c = env::temp_dir().join(format!("awarec_vulkan_probe_{pid}_{seq}.c"));
    let probe_out = env::temp_dir().join(format!("awarec_vulkan_probe_{pid}_{seq}.out"));
    let probe_src = "#include <vulkan/vulkan.h>\nint main(void) { uint32_t v = 0; (void)vkEnumerateInstanceVersion(&v); return 0; }\n";
    fs::write(&probe_c, probe_src).map_err(|err| CodegenError {
        message: format!("failed to write Vulkan dependency probe: {err}"),
    })?;

    let vk_flag = match target {
        TargetPlatform::LinuxX86_64 => "-lvulkan",
        TargetPlatform::WindowsX86_64 => "-lvulkan-1",
    };

    let mut cmd = Command::new(cc);
    cmd.arg("-std=c11");
    for inc in include_dirs {
        cmd.arg("-I").arg(inc);
    }
    let mut link_tail: Vec<String> = Vec::new();
    for flag in pkg_flags.iter().chain(extra_flags.iter()) {
        if flag.starts_with("-I") || flag.starts_with("-D") || flag == "-nostdinc" {
            cmd.arg(flag);
        } else if flag != "-mwindows" {
            link_tail.push(flag.clone());
        }
    }
    cmd.arg(&probe_c).arg("-o").arg(&probe_out);
    for f in &link_tail {
        cmd.arg(f);
    }
    if !link_tail
        .iter()
        .any(|f| f == vk_flag || f.eq_ignore_ascii_case(vk_flag))
    {
        cmd.arg(vk_flag);
    }

    let probe_res = cmd.output();
    let _ = fs::remove_file(&probe_c);
    let _ = fs::remove_file(&probe_out);

    match probe_res {
        Ok(out) if out.status.success() => Ok(pkg_flags),
        _ => Err(missing_vulkan_error(target)),
    }
}

fn missing_vulkan_error(target: TargetPlatform) -> CodegenError {
    let msg = match target {
        TargetPlatform::LinuxX86_64 => {
            "Missing Vulkan development library: install `vulkan-headers` and `vulkan-loader-devel` on Fedora (`sudo dnf install vulkan-headers vulkan-loader-devel`) or `libvulkan-dev` on Debian/Ubuntu (`sudo apt install libvulkan-dev`)"
        }
        TargetPlatform::WindowsX86_64 => {
            "Missing Vulkan development library for Windows cross-compilation: install Vulkan SDK headers/libs and pass `-I<include_dir> -L<lib_dir> -lvulkan-1`"
        }
    };
    CodegenError {
        message: msg.to_string(),
    }
}

fn find_c_compiler(target: TargetPlatform) -> Result<String, CodegenError> {
    let candidates: &[&str] = match target {
        TargetPlatform::LinuxX86_64 => &["gcc", "clang", "cc"],
        TargetPlatform::WindowsX86_64 => &["x86_64-w64-mingw32-gcc"],
    };

    for &candidate in candidates {
        if Command::new(candidate)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            return Ok(candidate.to_string());
        }
    }

    let hint = match target {
        TargetPlatform::LinuxX86_64 => {
            "install `gcc` on Fedora (`sudo dnf install gcc`) or Debian/Ubuntu (`sudo apt install build-essential`)"
        }
        TargetPlatform::WindowsX86_64 => {
            "install `mingw64-gcc` on Fedora or `gcc-mingw-w64-x86-64` on Debian/Ubuntu"
        }
    };
    Err(CodegenError {
        message: format!(
            "Missing C compiler for {} (tried: {}): {hint}",
            target.label(),
            candidates.join(", ")
        ),
    })
}

// ============================================================================
// C11 Code Generator
// ============================================================================

#[derive(Clone)]
struct ActiveTryFrame {
    frame_var: String,
    policy: TryPolicy,
    components: HashSet<String>,
    snap_vars: Vec<String>,
}

struct CGenerator<'a> {
    out: String,
    indent: usize,
    target: TargetPlatform,
    source_file: String,
    fn_source_files: HashMap<String, String>,
    current_source_file: String,

    soa_components: Vec<&'a ComponentDecl>,
    lease_components: Vec<&'a ComponentDecl>,
    consts: Vec<&'a ConstDecl>,
    user_structs: Vec<&'a StructDecl>,
    user_enums: Vec<&'a EnumDecl>,
    extern_fns: Vec<&'a ExternFnDecl>,
    bridge_fns: Vec<&'a FnDecl>,
    core_fns: Vec<&'a FnDecl>,

    soa_names: HashSet<String>,
    soa_cap_exprs: HashMap<String, String>,
    lease_names: HashSet<String>,
    const_types: HashMap<String, Type>,
    const_int_values: HashMap<String, i64>,
    struct_names: HashSet<String>,
    enum_names: HashSet<String>,
    extern_names: HashSet<String>,
    comp_field_types: HashMap<(String, String), Type>,
    struct_field_types: HashMap<(String, String), Type>,
    enum_variants: HashMap<(String, String), Option<Type>>,
    fn_return_types: HashMap<String, Type>,
    fn_param_types: HashMap<String, Vec<Type>>,
    fn_param_modes: HashMap<String, Vec<ParamMode>>,
    list_elem_types: Vec<Type>,
    array_types: Vec<(Type, usize)>,
    slice_elem_types: Vec<Type>,
    fixed_str_caps: Vec<usize>,

    /// Per-function state during body emission.
    var_scopes: Vec<HashMap<String, Type>>,
    ref_params: HashMap<String, ParamMode>,
    slice_params: HashMap<String, ParamMode>,
    current_fn_return_type: Type,
    active_try_frames: Vec<ActiveTryFrame>,
    loop_try_depth_stack: Vec<usize>,
    active_brief_frames: Vec<String>,
    loop_brief_depth_stack: Vec<usize>,
    active_loan_frames: Vec<String>,
    loop_loan_depth_stack: Vec<usize>,
    mocked_bridge_fns: HashSet<String>,
    active_mock_frames: Vec<Vec<(String, String)>>,
    loop_mock_depth_stack: Vec<usize>,
    try_counter: usize,
    brief_counter: usize,
    loan_counter: usize,
    mock_counter: usize,
    match_counter: usize,
    for_counter: usize,
    parallel_counter: usize,
    prop_counter: usize,
    prop_seed: Option<u64>,
    uses_parallel_for: bool,
    uses_forall: bool,
    parallel_helpers: String,
    prop_helpers: String,
    last_line_directive: Option<(String, usize)>,
}

impl<'a> CGenerator<'a> {
    fn new(
        source_file: &str,
        fn_source_files: &HashMap<String, String>,
        program: &'a Program,
        bridge_modules: &'a [(String, Program)],
        target: TargetPlatform,
        prop_seed: Option<u64>,
    ) -> Self {
        let mut soa_components = Vec::new();
        let mut lease_components = Vec::new();
        let mut consts = Vec::new();
        let mut user_structs = Vec::new();
        let mut user_enums = Vec::new();
        let mut extern_fns = Vec::new();
        let mut bridge_fns = Vec::new();
        let mut core_fns = Vec::new();

        let mut soa_names = HashSet::new();
        let mut lease_names = HashSet::new();
        let mut const_types = HashMap::new();
        let mut const_int_values = HashMap::new();
        let mut struct_names = HashSet::new();
        let mut enum_names = HashSet::new();
        let mut extern_names = HashSet::new();
        let mut seen_fn_names = HashSet::new();
        let mut comp_field_types = HashMap::new();
        let mut struct_field_types = HashMap::new();
        let mut enum_variants = HashMap::new();
        let mut fn_return_types = HashMap::new();
        let mut fn_param_types = HashMap::new();
        let mut fn_param_modes = HashMap::new();

        // Collect from bridge modules first.
        for (_, bprog) in bridge_modules {
            for item in &bprog.items {
                match item {
                    Item::Component(c) => {
                        if soa_names.insert(c.name.clone()) {
                            for field in &c.fields {
                                comp_field_types
                                    .insert((c.name.clone(), field.name.clone()), field.ty.clone());
                            }
                            soa_components.push(c);
                        }
                    }
                    Item::LeaseComponent(c) => {
                        if lease_names.insert(c.name.clone()) {
                            for field in &c.fields {
                                comp_field_types
                                    .insert((c.name.clone(), field.name.clone()), field.ty.clone());
                            }
                            lease_components.push(c);
                        }
                    }
                    Item::Struct(s) => {
                        if struct_names.insert(s.name.clone()) {
                            for field in &s.fields {
                                struct_field_types
                                    .insert((s.name.clone(), field.name.clone()), field.ty.clone());
                            }
                            user_structs.push(s);
                        }
                    }
                    Item::Enum(e) => {
                        if enum_names.insert(e.name.clone()) {
                            for v in &e.variants {
                                enum_variants
                                    .insert((e.name.clone(), v.name.clone()), v.payload.clone());
                            }
                            user_enums.push(e);
                        }
                    }
                    Item::Import(_) => {}
                    Item::Const(c) => {
                        if !const_types.contains_key(&c.name) {
                            const_types.insert(c.name.clone(), c.ty.clone());
                            if let Some(iv) = const_int_literal_value(&c.value) {
                                const_int_values.insert(c.name.clone(), iv);
                            }
                            consts.push(c);
                        }
                    }
                    Item::ExternFn(e) => {
                        if extern_names.insert(e.name.clone()) {
                            fn_return_types.insert(e.name.clone(), e.return_type.clone());
                            fn_param_types.insert(
                                e.name.clone(),
                                e.params.iter().map(|p| p.ty.clone()).collect(),
                            );
                            fn_param_modes.insert(
                                e.name.clone(),
                                e.params.iter().map(|p| p.mode).collect(),
                            );
                            extern_fns.push(e);
                        }
                    }
                    Item::Fn(f) => {
                        if seen_fn_names.insert(f.name.clone()) {
                            fn_return_types.insert(f.name.clone(), f.return_type.clone());
                            fn_param_types.insert(
                                f.name.clone(),
                                f.params.iter().map(|p| p.ty.clone()).collect(),
                            );
                            fn_param_modes.insert(
                                f.name.clone(),
                                f.params.iter().map(|p| p.mode).collect(),
                            );
                            bridge_fns.push(f);
                        }
                    }
                }
            }
        }

        // Collect from primary program.
        for item in &program.items {
            match item {
                Item::Component(c) => {
                    if soa_names.insert(c.name.clone()) {
                        for field in &c.fields {
                            comp_field_types
                                .insert((c.name.clone(), field.name.clone()), field.ty.clone());
                        }
                        soa_components.push(c);
                    }
                }
                Item::LeaseComponent(c) => {
                    if lease_names.insert(c.name.clone()) {
                        for field in &c.fields {
                            comp_field_types
                                .insert((c.name.clone(), field.name.clone()), field.ty.clone());
                        }
                        lease_components.push(c);
                    }
                }
                Item::Struct(s) => {
                    if struct_names.insert(s.name.clone()) {
                        for field in &s.fields {
                            struct_field_types
                                .insert((s.name.clone(), field.name.clone()), field.ty.clone());
                        }
                        user_structs.push(s);
                    }
                }
                Item::Enum(e) => {
                    if enum_names.insert(e.name.clone()) {
                        for v in &e.variants {
                            enum_variants
                                .insert((e.name.clone(), v.name.clone()), v.payload.clone());
                        }
                        user_enums.push(e);
                    }
                }
                Item::Import(_) => {}
                Item::Const(c) => {
                    if !const_types.contains_key(&c.name) {
                        const_types.insert(c.name.clone(), c.ty.clone());
                        if let Some(iv) = const_int_literal_value(&c.value) {
                            const_int_values.insert(c.name.clone(), iv);
                        }
                        consts.push(c);
                    }
                }
                Item::ExternFn(e) => {
                    if extern_names.insert(e.name.clone()) {
                        fn_return_types.insert(e.name.clone(), e.return_type.clone());
                        fn_param_types.insert(
                            e.name.clone(),
                            e.params.iter().map(|p| p.ty.clone()).collect(),
                        );
                        fn_param_modes.insert(
                            e.name.clone(),
                            e.params.iter().map(|p| p.mode).collect(),
                        );
                        extern_fns.push(e);
                    }
                }
                Item::Fn(f) => {
                    if seen_fn_names.insert(f.name.clone()) {
                        fn_return_types.insert(f.name.clone(), f.return_type.clone());
                        fn_param_types.insert(
                            f.name.clone(),
                            f.params.iter().map(|p| p.ty.clone()).collect(),
                        );
                        fn_param_modes.insert(
                            f.name.clone(),
                            f.params.iter().map(|p| p.mode).collect(),
                        );
                        core_fns.push(f);
                    }
                }
            }
        }

        let mut list_elem_types = Vec::new();
        let mut seen_list_suffixes = HashSet::new();
        for (_, bprog) in bridge_modules {
            collect_list_types_in_program(
                bprog,
                &const_int_values,
                &mut seen_list_suffixes,
                &mut list_elem_types,
            );
        }
        collect_list_types_in_program(
            program,
            &const_int_values,
            &mut seen_list_suffixes,
            &mut list_elem_types,
        );

        let mut soa_cap_exprs = HashMap::new();
        for comp in &soa_components {
            let cap_expr = match &comp.capacity {
                Some(cap) => format!("{}u", resolve_array_len_map(cap, &const_int_values)),
                None => "AWARE_SOA_CAPACITY".to_string(),
            };
            soa_cap_exprs.insert(comp.name.clone(), cap_expr);
        }

        let mut cg = Self {
            out: String::with_capacity(8192),
            indent: 0,
            target,
            source_file: source_file.to_string(),
            fn_source_files: fn_source_files.clone(),
            current_source_file: source_file.to_string(),
            soa_components,
            lease_components,
            consts,
            user_structs,
            user_enums,
            extern_fns,
            bridge_fns,
            core_fns,
            soa_names,
            soa_cap_exprs,
            lease_names,
            const_types,
            const_int_values,
            struct_names,
            enum_names,
            extern_names,
            comp_field_types,
            struct_field_types,
            enum_variants,
            fn_return_types,
            fn_param_types,
            fn_param_modes,
            list_elem_types,
            array_types: Vec::new(),
            slice_elem_types: Vec::new(),
            fixed_str_caps: Vec::new(),
            var_scopes: Vec::new(),
            ref_params: HashMap::new(),
            slice_params: HashMap::new(),
            current_fn_return_type: Type::Void,
            active_try_frames: Vec::new(),
            loop_try_depth_stack: Vec::new(),
            active_brief_frames: Vec::new(),
            loop_brief_depth_stack: Vec::new(),
            active_loan_frames: Vec::new(),
            loop_loan_depth_stack: Vec::new(),
            mocked_bridge_fns: collect_mocked_bridges_in_program(program),
            active_mock_frames: Vec::new(),
            loop_mock_depth_stack: Vec::new(),
            try_counter: 0,
            brief_counter: 0,
            loan_counter: 0,
            mock_counter: 0,
            match_counter: 0,
            for_counter: 0,
            parallel_counter: 0,
            prop_counter: 0,
            prop_seed,
            uses_parallel_for: program_uses_parallel_for(program),
            uses_forall: program_uses_forall(program),
            parallel_helpers: String::new(),
            prop_helpers: String::new(),
            last_line_directive: None,
        };
        cg.collect_all_array_types(program, bridge_modules);
        cg
    }

    fn emit_translation_unit(&mut self) -> Result<(), CodegenError> {
        self.emit_preamble();
        self.emit_consts()?;
        self.emit_lease_handles();
        self.emit_brief_runtime();
        self.emit_try_runtime();
        self.emit_string_runtime();
        self.emit_file_io_runtime();
        self.emit_fixed_str_runtime();
        self.emit_list_bounds_helper();
        let mut emitted_arrays: HashSet<String> = HashSet::new();
        let mut emitted_lists: HashSet<String> = HashSet::new();
        self.emit_primitive_arrays_and_lists(&mut emitted_arrays, &mut emitted_lists);
        self.emit_user_structs_and_enums(&mut emitted_arrays, &mut emitted_lists);
        self.emit_remaining_arrays_and_lists(&mut emitted_arrays, &mut emitted_lists);
        self.emit_slice_types();
        self.emit_soa_components();
        self.emit_lease_pools();
        self.emit_os_bridge_externs();
        self.emit_runtime_init();
        if self.uses_parallel_for {
            self.emit_parallel_runtime();
        }
        if self.uses_forall {
            self.emit_prop_runtime();
        }
        self.emit_fn_prototypes();
        self.emit_mock_dispatch_slots();

        // Bind user-code `aware_fail` to the `#line`-aware location trap helper.
        self.out
            .push_str("#define aware_fail(msg) aware_fail_at((msg), __FILE__, __LINE__)\n\n");

        // Emit bridge module functions first (as `static inline` so unused exports
        // never trigger `-Wunused-function`), then core functions (with any outlined
        // `parallel_for` workers and `forall` property evaluators placed right before core defs).
        let bridge_fns = self.bridge_fns.clone();
        for f in bridge_fns {
            self.emit_fn_def(f, true)?;
        }
        let saved_out = std::mem::take(&mut self.out);
        let core_fns = self.core_fns.clone();
        for f in core_fns {
            self.emit_fn_def(f, false)?;
        }
        let core_defs = std::mem::replace(&mut self.out, saved_out);
        if !self.parallel_helpers.is_empty() {
            self.out
                .push_str("/* === Stage 4.5b: Outlined parallel_for Workers === */\n");
            self.out.push_str(&self.parallel_helpers);
        }
        if !self.prop_helpers.is_empty() {
            self.out
                .push_str("/* === Stage 4.6b: Outlined forall Property Evaluators === */\n");
            self.out.push_str(&self.prop_helpers);
        }
        self.out.push_str(&core_defs);

        self.emit_c_main()?;
        Ok(())
    }

    fn emit_preamble(&mut self) {
        let _ = writeln!(
            self.out,
            "/* Generated by awarec (Stage 4: Deterministic C11 Backend — Target: {}) */",
            self.target.label()
        );
        if self.uses_parallel_for {
            self.out.push_str(
                r#"#ifndef _WIN32
#ifndef _POSIX_C_SOURCE
#define _POSIX_C_SOURCE 200809L
#endif
#include <pthread.h>
#include <unistd.h>
#endif
"#,
            );
        }
        self.out.push_str(
            r#"#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#endif
#include <errno.h>
#include <inttypes.h>
#include <math.h>
#include <setjmp.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define AWARE_SOA_CAPACITY 1024u
#define AWARE_LEASE_CAPACITY 256u
#define AWARE_WHEEL_BUCKETS 64u
"#,
        );
        let _ = writeln!(
            self.out,
            "#define AWARE_SOURCE_FILE \"{}\"\n",
            escape_c_string(&self.source_file.replace('\\', "/"))
        );
        self.out.push_str(
            r#"static inline _Noreturn void aware_unreachable_at(const char *file, int line) {
    fprintf(
        stderr,
        "aware runtime trap [unreachable] at %s:%d: reached unexpected control-flow path\n",
        file,
        line
    );
    fflush(stderr);
    exit(1);
}
#define aware_unreachable() aware_unreachable_at(__FILE__, __LINE__)

"#,
        );
        self.out.push_str(
            r#"#ifndef AWARE_STRING_DEFINED
#define AWARE_STRING_DEFINED
typedef struct {
    const char *ptr;
    size_t len;
} AwareString;
#endif

static inline AwareString aware_str(const char *s) {
    AwareString res;
    res.ptr = s ? s : "";
    res.len = strlen(res.ptr);
    return res;
}

static inline bool aware_str_eq(AwareString a, AwareString b) {
    return a.len == b.len && (a.len == 0 || memcmp(a.ptr, b.ptr, a.len) == 0);
}

static inline int64_t aware_abs_i64(int64_t v) {
    return (v < 0LL) ? -v : v;
}

static inline double aware_abs_f64(double v) {
    return fabs(v);
}

static inline int64_t aware_min_i64(int64_t a, int64_t b) {
    return (a < b) ? a : b;
}

static inline double aware_min_f64(double a, double b) {
    return fmin(a, b);
}

static inline int64_t aware_max_i64(int64_t a, int64_t b) {
    return (a > b) ? a : b;
}

static inline double aware_max_f64(double a, double b) {
    return fmax(a, b);
}

static inline int64_t aware_math_clamp_i64(int64_t v, int64_t lo, int64_t hi) {
    return (v < lo) ? lo : ((v > hi) ? hi : v);
}

static inline double aware_math_clamp_f64(double v, double lo, double hi) {
    return (v < lo) ? lo : ((v > hi) ? hi : v);
}

static inline int64_t aware_bit_not_i64(int64_t v) {
    return (int64_t)(~(uint64_t)v);
}

static inline int64_t aware_bit_shl_i64(int64_t lhs, int64_t rhs) {
    uint64_t shift = ((uint64_t)rhs) & 63u;
    return (int64_t)(((uint64_t)lhs) << shift);
}

static inline int64_t aware_bit_shr_i64(int64_t lhs, int64_t rhs) {
    uint64_t shift = ((uint64_t)rhs) & 63u;
    return (int64_t)(((uint64_t)lhs) >> shift);
}

static int aware_g_argc = 0;
static char **aware_g_argv = NULL;

"#,
        );
    }

    fn emit_consts(&mut self) -> Result<(), CodegenError> {
        if self.consts.is_empty() {
            return Ok(());
        }
        self.out
            .push_str("/* === Top-Level Immutable Constants === */\n");
        let consts = self.consts.clone();
        for c in consts {
            let val_code = match (&c.ty, &c.value) {
                (Type::String, Expr::StringLit(s, _)) => {
                    format!(
                        "((AwareString){{ .ptr = \"{}\", .len = {}u }})",
                        escape_c_string(s),
                        s.len()
                    )
                }
                _ => format!("({})", self.emit_expr(&c.value)?),
            };
            let _ = writeln!(self.out, "#define aware_c_{} {val_code}", c.name);
        }
        self.out.push('\n');
        Ok(())
    }

    fn emit_soa_components(&mut self) {
        if self.soa_components.is_empty() {
            return;
        }
        self.out
            .push_str("/* === Stage 4.1: Packed SoA Component Arrays === */\n");
        let comps = self.soa_components.clone();
        for comp in comps {
            let cap_expr = self
                .soa_cap_exprs
                .get(&comp.name)
                .cloned()
                .unwrap_or_else(|| "AWARE_SOA_CAPACITY".to_string());
            let _ = writeln!(self.out, "typedef struct {{");
            let _ = writeln!(self.out, "    size_t count;");
            let _ = writeln!(self.out, "    size_t capacity;");
            for field in &comp.fields {
                let c_ty = self.c_type(&field.ty);
                let _ = writeln!(
                    self.out,
                    "    {c_ty} f_{}[{cap_expr}];",
                    field.name
                );
            }
            let _ = writeln!(self.out, "}} AwareSoA_{};", comp.name);
            let _ = writeln!(
                self.out,
                "static AwareSoA_{0} aware_soa_{0} = {{ .count = 0, .capacity = {cap_expr} }};\n",
                comp.name
            );
        }
    }

    fn emit_lease_handles(&mut self) {
        if self.lease_components.is_empty() {
            return;
        }
        self.out
            .push_str("/* === Stage 4.2a: Timing-Wheel Lease Component Handles === */\n");
        let leases = self.lease_components.clone();
        for lease in &leases {
            let name = &lease.name;
            let _ = writeln!(
                self.out,
                "typedef struct {{\n    uint32_t slot;\n    uint32_t gen;\n}} AwareLeaseHandle_{name};\n"
            );
        }
    }

    fn emit_lease_pools(&mut self) {
        if self.lease_components.is_empty() {
            return;
        }
        self.out
            .push_str("/* === Stage 4.2b: Timing-Wheel Lease Component Runtime === */\n");
        let leases = self.lease_components.clone();
        for lease in &leases {
            let name = &lease.name;
            let cap_expr = match &lease.capacity {
                Some(cap) => format!("{}u", self.resolve_array_len(cap)),
                None => "AWARE_LEASE_CAPACITY".to_string(),
            };

            let _ = writeln!(self.out, "typedef struct {{");
            let _ = writeln!(self.out, "    uint32_t gen[{cap_expr}];");
            let _ = writeln!(self.out, "    bool occupied[{cap_expr}];");
            let _ = writeln!(self.out, "    int32_t bucket_head[AWARE_WHEEL_BUCKETS];");
            let _ = writeln!(self.out, "    int32_t next_in_bucket[{cap_expr}];");
            let _ = writeln!(self.out, "    uint32_t expire_tick[{cap_expr}];");
            let _ = writeln!(self.out, "    uint32_t free_stack[{cap_expr}];");
            let _ = writeln!(self.out, "    uint32_t free_top;");
            let _ = writeln!(self.out, "    uint32_t current_tick;");
            for field in &lease.fields {
                let c_ty = self.c_type(&field.ty);
                let _ = writeln!(
                    self.out,
                    "    {c_ty} f_{}[{cap_expr}];",
                    field.name
                );
            }
            let _ = writeln!(self.out, "}} AwareLeasePool_{name};");
            let _ = writeln!(
                self.out,
                "static AwareLeasePool_{name} aware_lease_{name};\n"
            );

            // Init
            let _ = writeln!(self.out, "static void aware_lease_init_{name}(void) {{");
            let _ = writeln!(self.out, "    aware_lease_{name}.current_tick = 0u;");
            let _ = writeln!(
                self.out,
                "    for (uint32_t b = 0u; b < AWARE_WHEEL_BUCKETS; ++b) {{"
            );
            let _ = writeln!(self.out, "        aware_lease_{name}.bucket_head[b] = -1;");
            let _ = writeln!(self.out, "    }}");
            let _ = writeln!(
                self.out,
                "    for (uint32_t s = 0u; s < {cap_expr}; ++s) {{"
            );
            let _ = writeln!(self.out, "        aware_lease_{name}.gen[s] = 1u;");
            let _ = writeln!(self.out, "        aware_lease_{name}.occupied[s] = false;");
            let _ = writeln!(self.out, "        aware_lease_{name}.next_in_bucket[s] = -1;");
            let _ = writeln!(self.out, "        aware_lease_{name}.expire_tick[s] = 0u;");
            let _ = writeln!(
                self.out,
                "        aware_lease_{name}.free_stack[s] = ({cap_expr} - 1u) - s;"
            );
            let _ = writeln!(self.out, "    }}");
            let _ = writeln!(
                self.out,
                "    aware_lease_{name}.free_top = {cap_expr};"
            );
            let _ = writeln!(self.out, "}}\n");

            // Inline alive check (validates bounds, occupancy, and generation counter)
            let _ = writeln!(
                self.out,
                "static inline bool aware_alive_{name}(AwareLeaseHandle_{name} h) {{"
            );
            let _ = writeln!(
                self.out,
                "    return h.gen != 0u && h.slot < {cap_expr} && aware_lease_{name}.occupied[h.slot] && aware_lease_{name}.gen[h.slot] == h.gen;"
            );
            let _ = writeln!(self.out, "}}\n");

            // Spawn with TTL ticks placed into timing-wheel bucket
            let _ = writeln!(
                self.out,
                "static AwareLeaseHandle_{name} aware_lease_spawn_{name}(int64_t ttl_ticks) {{"
            );
            let _ = writeln!(
                self.out,
                "    if (ttl_ticks <= 0 || aware_lease_{name}.free_top == 0u) {{"
            );
            let _ = writeln!(
                self.out,
                "        return (AwareLeaseHandle_{name}){{ .slot = 0u, .gen = 0u }};"
            );
            let _ = writeln!(self.out, "    }}");
            let _ = writeln!(
                self.out,
                "    volatile uint32_t slot = aware_lease_{name}.free_stack[--aware_lease_{name}.free_top];"
            );
            let _ = writeln!(self.out, "    aware_lease_{name}.occupied[slot] = true;");
            for field in &lease.fields {
                let zero = self.c_zero_value(&field.ty);
                let _ = writeln!(
                    self.out,
                    "    aware_lease_{name}.f_{}[slot] = {zero};",
                    field.name
                );
            }
            let _ = writeln!(
                self.out,
                "    uint32_t exp = aware_lease_{name}.current_tick + (uint32_t)ttl_ticks;"
            );
            let _ = writeln!(
                self.out,
                "    uint32_t bucket = exp & (AWARE_WHEEL_BUCKETS - 1u);"
            );
            let _ = writeln!(self.out, "    aware_lease_{name}.expire_tick[slot] = exp;");
            let _ = writeln!(
                self.out,
                "    aware_lease_{name}.next_in_bucket[slot] = aware_lease_{name}.bucket_head[bucket];"
            );
            let _ = writeln!(
                self.out,
                "    aware_lease_{name}.bucket_head[bucket] = (int32_t)slot;"
            );
            let _ = writeln!(
                self.out,
                "    return (AwareLeaseHandle_{name}){{ .slot = slot, .gen = aware_lease_{name}.gen[slot] }};"
            );
            let _ = writeln!(self.out, "}}\n");

            // Timing-wheel tick advancing bucket expiration
            let _ = writeln!(self.out, "static void aware_lease_tick_{name}(void) {{");
            let _ = writeln!(self.out, "    aware_lease_{name}.current_tick += 1u;");
            let _ = writeln!(
                self.out,
                "    uint32_t bucket = aware_lease_{name}.current_tick & (AWARE_WHEEL_BUCKETS - 1u);"
            );
            let _ = writeln!(
                self.out,
                "    int32_t *link = &aware_lease_{name}.bucket_head[bucket];"
            );
            let _ = writeln!(self.out, "    while (*link >= 0) {{");
            let _ = writeln!(self.out, "        uint32_t slot = (uint32_t)(*link);");
            let _ = writeln!(
                self.out,
                "        if (aware_lease_{name}.expire_tick[slot] <= aware_lease_{name}.current_tick) {{"
            );
            let _ = writeln!(
                self.out,
                "            *link = aware_lease_{name}.next_in_bucket[slot];"
            );
            let _ = writeln!(
                self.out,
                "            aware_lease_{name}.next_in_bucket[slot] = -1;"
            );
            let _ = writeln!(
                self.out,
                "            aware_lease_{name}.occupied[slot] = false;"
            );
            let _ = writeln!(self.out, "            aware_lease_{name}.gen[slot] += 1u;");
            let _ = writeln!(
                self.out,
                "            if (aware_lease_{name}.gen[slot] == 0u) aware_lease_{name}.gen[slot] = 1u;"
            );
            let _ = writeln!(
                self.out,
                "            aware_lease_{name}.free_stack[aware_lease_{name}.free_top++] = slot;"
            );
            let _ = writeln!(self.out, "        }} else {{");
            let _ = writeln!(
                self.out,
                "            link = &aware_lease_{name}.next_in_bucket[slot];"
            );
            let _ = writeln!(self.out, "        }}");
            let _ = writeln!(self.out, "    }}");
            let _ = writeln!(self.out, "}}\n");
        }

        // C11 _Generic dispatch macro `aware_alive(handle)` across all lease types.
        self.out.push_str("#define aware_alive(h) _Generic((h)");
        for lease in &leases {
            let _ = write!(
                self.out,
                ", \\\n    AwareLeaseHandle_{0}: aware_alive_{0}",
                lease.name
            );
        }
        self.out.push_str(" \\\n)(h)\n\n");
    }

    fn emit_brief_runtime(&mut self) {
        self.out.push_str(
            r#"/* === Stage 4.2c: Scoped Temporary Memory Bump Arena (`brief { ... }`) === */
#ifndef AWARE_BRIEF_CAPACITY
#define AWARE_BRIEF_CAPACITY (64u * 1024u)
#endif

static unsigned char aware_brief_buf[AWARE_BRIEF_CAPACITY];
static size_t aware_brief_offset = 0u;
static size_t aware_brief_depth = 0u;

static inline char *aware_brief_alloc(size_t size, const char *file, int line) {
    size_t aligned = (size + 7u) & ~(size_t)7u;
    size_t remaining = (aware_brief_offset <= (size_t)AWARE_BRIEF_CAPACITY)
        ? ((size_t)AWARE_BRIEF_CAPACITY - aware_brief_offset)
        : 0u;
    if (aligned > remaining) {
        fprintf(
            stderr,
            "aware brief buffer overflow at %s:%d: requested %zu bytes (aligned %zu), remaining %zu bytes, total brief capacity %zu bytes\n",
            file,
            line,
            size,
            aligned,
            remaining,
            (size_t)AWARE_BRIEF_CAPACITY
        );
        fflush(stderr);
        exit(1);
    }
    char *ptr = (char *)(aware_brief_buf + aware_brief_offset);
    aware_brief_offset += aligned;
    return ptr;
}

/* === Stage 4.2d: Scoped Runtime Heap Memory (`loan { ... }`) === */
typedef struct AwareLoanNode {
    void *ptr;
    struct AwareLoanNode *next;
} AwareLoanNode;

typedef struct AwareLoanFrame {
    AwareLoanNode *head;
    struct AwareLoanFrame *prev;
} AwareLoanFrame;

static AwareLoanFrame *aware_loan_top = NULL;

static inline void aware_loan_push(AwareLoanFrame *frame) {
    frame->head = NULL;
    frame->prev = aware_loan_top;
    aware_loan_top = frame;
}

static inline void aware_loan_pop(AwareLoanFrame *frame) {
    AwareLoanNode *cur = frame->head;
    while (cur != NULL) {
        AwareLoanNode *next = cur->next;
        free(cur->ptr);
        free(cur);
        cur = next;
    }
    frame->head = NULL;
    aware_loan_top = frame->prev;
}

static inline void aware_loan_unwind_to(AwareLoanFrame *target) {
    while (aware_loan_top != NULL && aware_loan_top != target) {
        aware_loan_pop(aware_loan_top);
    }
}

static inline char *aware_loan_alloc(size_t size, const char *file, int line) {
    size_t req = (size == 0u) ? 1u : size;
    void *mem = malloc(req);
    if (mem == NULL) {
        fprintf(
            stderr,
            "aware loan allocation failed at %s:%d: out of memory requesting %zu bytes\n",
            file,
            line,
            size
        );
        fflush(stderr);
        exit(1);
    }
    if (aware_loan_top != NULL) {
        AwareLoanNode *node = (AwareLoanNode *)malloc(sizeof(AwareLoanNode));
        if (node == NULL) {
            free(mem);
            fprintf(
                stderr,
                "aware loan allocation failed at %s:%d: out of memory tracking %zu-byte allocation\n",
                file,
                line,
                size
            );
            fflush(stderr);
            exit(1);
        }
        node->ptr = mem;
        node->next = aware_loan_top->head;
        aware_loan_top->head = node;
    }
    return (char *)mem;
}

static inline char *aware_temp_alloc(size_t size, const char *file, int line) {
    if (aware_brief_depth > 0u) {
        return aware_brief_alloc(size, file, line);
    }
    if (aware_loan_top != NULL) {
        return aware_loan_alloc(size, file, line);
    }
    size_t req = (size == 0u) ? 1u : size;
    char *ptr = (char *)malloc(req);
    if (ptr == NULL) {
        fprintf(
            stderr,
            "aware allocation failed at %s:%d: out of memory requesting %zu bytes\n",
            file,
            line,
            size
        );
        fflush(stderr);
        exit(1);
    }
    return ptr;
}

"#,
        );
    }

    fn emit_try_runtime(&mut self) {
        self.out.push_str(
            r#"/* === Stage 4.3: Component-Scoped Try Policy Runtime (rollback/clamp/skip/halt) === */
typedef struct AwareTryFrame {
    jmp_buf env;
    AwareString error_msg;
    size_t brief_offset;
    size_t brief_depth;
    AwareLoanFrame *loan_top;
    struct AwareTryFrame *prev;
} AwareTryFrame;

static AwareTryFrame *aware_try_top = NULL;

static inline _Noreturn void aware_fail(AwareString msg) {
    if (aware_try_top != NULL) {
        aware_try_top->error_msg = msg;
        longjmp(aware_try_top->env, 1);
    }
    fprintf(stderr, "aware fatal fail: %.*s\n", (int)msg.len, msg.ptr);
    fflush(stderr);
    exit(1);
}

static inline _Noreturn void aware_fail_at(AwareString msg, const char *file, int line) {
    if (aware_try_top != NULL) {
        aware_try_top->error_msg = msg;
        longjmp(aware_try_top->env, 1);
    }
    fprintf(stderr, "aware fatal fail at %s:%d: %.*s\n", file, line, (int)msg.len, msg.ptr);
    fflush(stderr);
    exit(1);
}

static inline void aware_assert_at(bool cond, AwareString msg, const char *file, int line) {
    if (!cond) {
        if (aware_try_top != NULL) {
            aware_try_top->error_msg = msg;
            longjmp(aware_try_top->env, 1);
        }
        fprintf(
            stderr,
            "aware runtime trap [assert] at %s:%d: %.*s\n",
            file,
            line,
            (int)msg.len,
            msg.ptr
        );
        fflush(stderr);
        exit(1);
    }
}
#define aware_assert(cond, msg) aware_assert_at((cond), (msg), __FILE__, __LINE__)

static inline int64_t aware_clamp_i64(int64_t v) {
    return (v < 0LL) ? 0LL : v;
}

static inline double aware_clamp_f64(double v) {
    return (isnan(v) || isinf(v) || v < 0.0) ? 0.0 : v;
}

static inline size_t aware_clamp_soa_idx(int64_t idx, size_t cap) {
    if (idx < 0LL) {
        return 0u;
    }
    if ((uint64_t)idx >= (uint64_t)cap) {
        return cap - 1u;
    }
    return (size_t)idx;
}

static inline size_t aware_check_soa_idx(const char *comp, int64_t idx, size_t cap, const char *file, int line) {
    if (idx < 0LL || (uint64_t)idx >= (uint64_t)cap) {
        static char err_buf[320];
        snprintf(
            err_buf,
            sizeof(err_buf),
            "%s SoA index out of bounds at %s:%d (index=%" PRId64 ", cap=%" PRIu64 ")",
            comp,
            file,
            line,
            idx,
            (uint64_t)cap
        );
        aware_fail(aware_str(err_buf));
    }
    return (size_t)idx;
}

static inline size_t aware_arr_idx(int64_t idx, size_t len, const char *file, int line) {
    if (idx < 0LL || (uint64_t)idx >= (uint64_t)len) {
        static char err_buf[320];
        snprintf(
            err_buf,
            sizeof(err_buf),
            "array index out of bounds at %s:%d (index=%" PRId64 ", len=%" PRIu64 ")",
            file,
            line,
            idx,
            (uint64_t)len
        );
        aware_fail(aware_str(err_buf));
    }
    return (size_t)idx;
}

static inline size_t aware_slice_idx(int64_t idx, int64_t len, const char *file, int line) {
    if (idx < 0LL || idx >= len) {
        static char err_buf[320];
        snprintf(
            err_buf,
            sizeof(err_buf),
            "slice index out of bounds at %s:%d (index=%" PRId64 ", len=%" PRId64 ")",
            file,
            line,
            idx,
            len
        );
        aware_fail(aware_str(err_buf));
    }
    return (size_t)idx;
}

"#,
        );
    }

    fn emit_string_runtime(&mut self) {
        self.out.push_str(
            r#"/* === Stage 4.3a: Portable C11 String Operations & Conversions === */
static inline void aware_fstr_copy_checked(
    char *dst_data,
    size_t *dst_len,
    size_t cap,
    AwareString src,
    const char *target_name,
    const char *file,
    int line
) {
    if (src.len > cap) {
        fprintf(
            stderr,
            "aware Str<%zu> overflow at %s:%d: target '%s' received %zu bytes (max capacity %zu)\n",
            cap,
            file,
            line,
            target_name,
            src.len,
            cap
        );
        fflush(stderr);
        exit(1);
    }
    if (src.len > 0u) {
        memcpy(dst_data, src.ptr, src.len);
    }
    dst_data[src.len] = '\0';
    *dst_len = src.len;
}

static inline AwareString aware_str_concat(AwareString a, AwareString b, const char *file, int line) {
    size_t total = a.len + b.len;
    char *buf = aware_temp_alloc(total + 1u, file, line);
    if (buf == NULL) {
        aware_fail(aware_str("String concat out of memory"));
    }
    if (a.len > 0u) {
        memcpy(buf, a.ptr, a.len);
    }
    if (b.len > 0u) {
        memcpy(buf + a.len, b.ptr, b.len);
    }
    buf[total] = '\0';
    AwareString res;
    res.ptr = buf;
    res.len = total;
    return res;
}

static inline int64_t aware_str_len(AwareString s) {
    return (int64_t)s.len;
}

static inline AwareString aware_str_slice(AwareString s, int64_t start, int64_t end, const char *file, int line) {
    if (start < 0LL || end < 0LL) {
        fprintf(
            stderr,
            "aware String.slice negative index at %s:%d (start=%" PRId64 ", end=%" PRId64 ", len=%zu)\n",
            file,
            line,
            start,
            end,
            s.len
        );
        fflush(stderr);
        exit(1);
    }
    if (end < start || (uint64_t)end > (uint64_t)s.len) {
        static char err_buf[256];
        snprintf(
            err_buf,
            sizeof(err_buf),
            "String.slice out of bounds at %s:%d (start=%" PRId64 ", end=%" PRId64 ", len=%zu)",
            file,
            line,
            start,
            end,
            s.len
        );
        aware_fail(aware_str(err_buf));
    }
    size_t slice_len = (size_t)(end - start);
    char *buf = aware_temp_alloc(slice_len + 1u, file, line);
    if (buf == NULL) {
        aware_fail(aware_str("String.slice out of memory"));
    }
    if (slice_len > 0u) {
        memcpy(buf, s.ptr + (size_t)start, slice_len);
    }
    buf[slice_len] = '\0';
    AwareString res;
    res.ptr = buf;
    res.len = slice_len;
    return res;
}

static inline int64_t aware_str_find(AwareString s, AwareString sub) {
    if (sub.len == 0u) {
        return 0LL;
    }
    if (sub.len > s.len) {
        return -1LL;
    }
    size_t limit = s.len - sub.len;
    for (size_t i = 0u; i <= limit; ++i) {
        if (memcmp(s.ptr + i, sub.ptr, sub.len) == 0) {
            return (int64_t)i;
        }
    }
    return -1LL;
}

static inline int64_t aware_str_find_from(AwareString s, AwareString sub, int64_t start, const char *file, int line) {
    if (start < 0LL || (uint64_t)start > (uint64_t)s.len) {
        fprintf(
            stderr,
            "aware String.find_from out of bounds at %s:%d (start=%" PRId64 ", len=%zu)\n",
            file,
            line,
            start,
            s.len
        );
        fflush(stderr);
        exit(1);
    }
    size_t pos = (size_t)start;
    if (sub.len == 0u) {
        return (int64_t)pos;
    }
    if (sub.len > s.len - pos) {
        return -1LL;
    }
    size_t limit = s.len - sub.len;
    for (size_t i = pos; i <= limit; ++i) {
        if (memcmp(s.ptr + i, sub.ptr, sub.len) == 0) {
            return (int64_t)i;
        }
    }
    return -1LL;
}

static inline bool aware_str_contains(AwareString s, AwareString sub) {
    return aware_str_find(s, sub) >= 0LL;
}

static inline bool aware_str_starts_with(AwareString s, AwareString prefix) {
    return prefix.len <= s.len && (prefix.len == 0u || memcmp(s.ptr, prefix.ptr, prefix.len) == 0);
}

static inline int64_t aware_str_byte_at(AwareString s, int64_t index, const char *file, int line) {
    if (index < 0LL || (uint64_t)index >= (uint64_t)s.len) {
        fprintf(
            stderr,
            "aware String.byte_at out of bounds at %s:%d (index=%" PRId64 ", len=%zu)\n",
            file,
            line,
            index,
            s.len
        );
        fflush(stderr);
        exit(1);
    }
    return (int64_t)(unsigned char)s.ptr[(size_t)index];
}

static inline AwareString aware_str_char_at(AwareString s, int64_t index, const char *file, int line) {
    if (index < 0LL || (uint64_t)index >= (uint64_t)s.len) {
        static char err_buf[256];
        snprintf(
            err_buf,
            sizeof(err_buf),
            "String.char_at out of bounds at %s:%d (index=%" PRId64 ", len=%zu)",
            file,
            line,
            index,
            s.len
        );
        aware_fail(aware_str(err_buf));
    }
    char *buf = aware_temp_alloc(2u, file, line);
    if (buf == NULL) {
        aware_fail(aware_str("String.char_at out of memory"));
    }
    buf[0] = s.ptr[(size_t)index];
    buf[1] = '\0';
    AwareString res;
    res.ptr = buf;
    res.len = 1u;
    return res;
}

static inline AwareString aware_int_to_str(int64_t n, const char *file, int line) {
    char tmp[32];
    int len = snprintf(tmp, sizeof(tmp), "%" PRId64, n);
    if (len < 0) {
        aware_fail(aware_str("int_to_str formatting error"));
    }
    size_t ulen = (size_t)len;
    char *buf = aware_temp_alloc(ulen + 1u, file, line);
    if (buf == NULL) {
        aware_fail(aware_str("int_to_str out of memory"));
    }
    memcpy(buf, tmp, ulen + 1u);
    AwareString res;
    res.ptr = buf;
    res.len = ulen;
    return res;
}

static inline AwareString aware_float_to_str(double x, const char *file, int line) {
    if (x == 0.0) {
        x = 0.0;
    }
    char tmp[64];
    int len = snprintf(tmp, sizeof(tmp), "%.6g", x);
    if (len < 0 || (size_t)len >= sizeof(tmp)) {
        fprintf(stderr, "aware float_to_str formatting error at %s:%d\n", file, line);
        fflush(stderr);
        exit(1);
    }
    size_t ulen = (size_t)len;
    char *buf = aware_temp_alloc(ulen + 1u, file, line);
    if (buf == NULL) {
        aware_fail(aware_str("float_to_str out of memory"));
    }
    memcpy(buf, tmp, ulen + 1u);
    AwareString res;
    res.ptr = buf;
    res.len = ulen;
    return res;
}

static inline AwareString aware_float_to_str_fixed(double x, int64_t decimals, const char *file, int line) {
    if (x == 0.0) {
        x = 0.0;
    }
    int prec = 0;
    if (decimals < 0LL) {
        prec = 0;
    } else if (decimals > 15LL) {
        prec = 15;
    } else {
        prec = (int)decimals;
    }
    char tmp[128];
    int len = snprintf(tmp, sizeof(tmp), "%.*f", prec, x);
    if (len < 0) {
        fprintf(stderr, "aware float_to_str_fixed formatting error at %s:%d\n", file, line);
        fflush(stderr);
        exit(1);
    }
    size_t ulen = (size_t)len;
    char *buf = aware_temp_alloc(ulen + 1u, file, line);
    if (buf == NULL) {
        aware_fail(aware_str("float_to_str_fixed out of memory"));
    }
    if (ulen < sizeof(tmp)) {
        memcpy(buf, tmp, ulen + 1u);
    } else {
        snprintf(buf, ulen + 1u, "%.*f", prec, x);
    }
    AwareString res;
    res.ptr = buf;
    res.len = ulen;
    return res;
}

static inline int64_t aware_str_to_int(AwareString s, const char *file, int line) {
    if (s.len == 0u) {
        static char err_buf[320];
        snprintf(err_buf, sizeof(err_buf), "str_to_int failed at %s:%d: empty string", file, line);
        aware_fail(aware_str(err_buf));
    }
    size_t pos = 0u;
    bool neg = false;
    if (s.ptr[pos] == '-') {
        neg = true;
        pos += 1u;
    } else if (s.ptr[pos] == '+') {
        pos += 1u;
    }
    if (pos >= s.len) {
        static char err_buf[320];
        snprintf(err_buf, sizeof(err_buf), "str_to_int failed at %s:%d: no digits", file, line);
        aware_fail(aware_str(err_buf));
    }
    uint64_t acc = 0u;
    uint64_t limit = neg ? ((uint64_t)INT64_MAX + 1u) : (uint64_t)INT64_MAX;
    for (; pos < s.len; ++pos) {
        char c = s.ptr[pos];
        if (c < '0' || c > '9') {
            static char err_buf[320];
            snprintf(err_buf, sizeof(err_buf), "str_to_int failed at %s:%d: invalid integer", file, line);
            aware_fail(aware_str(err_buf));
        }
        uint64_t digit = (uint64_t)(c - '0');
        if (acc > (limit - digit) / 10u) {
            static char err_buf[320];
            snprintf(err_buf, sizeof(err_buf), "str_to_int failed at %s:%d: integer overflow", file, line);
            aware_fail(aware_str(err_buf));
        }
        acc = acc * 10u + digit;
    }
    if (neg) {
        if (acc == (uint64_t)INT64_MAX + 1u) {
            return INT64_MIN;
        }
        return -(int64_t)acc;
    }
    return (int64_t)acc;
}

"#,
        );
    }

    fn emit_file_io_runtime(&mut self) {
        self.out.push_str(
            r#"/* === Stage 4.3a1: Scoped File I/O (`file_read` / `file_write`) === */
static inline AwareString aware_file_read(AwareString path, const char *file, int line) {
    char stack_path[1024];
    char *heap_path = NULL;
    char *cpath = stack_path;
    if (path.len >= sizeof(stack_path)) {
        heap_path = (char *)malloc(path.len + 1u);
        if (heap_path == NULL) {
            fprintf(
                stderr,
                "aware file_read allocation failed at %s:%d: out of memory requesting %zu bytes for path\n",
                file,
                line,
                path.len + 1u
            );
            fflush(stderr);
            exit(1);
        }
        cpath = heap_path;
    }
    if (path.len > 0u) {
        memcpy(cpath, path.ptr, path.len);
    }
    cpath[path.len] = '\0';

    FILE *fp = fopen(cpath, "rb");
    if (fp == NULL) {
        int err = errno;
        fprintf(
            stderr,
            "aware file_read error at %s:%d: failed to open '%s': %s\n",
            file,
            line,
            cpath,
            strerror(err)
        );
        fflush(stderr);
        free(heap_path);
        exit(1);
    }
    if (fseek(fp, 0L, SEEK_END) != 0) {
        int err = errno;
        fprintf(
            stderr,
            "aware file_read error at %s:%d: failed to seek '%s': %s\n",
            file,
            line,
            cpath,
            strerror(err)
        );
        fflush(stderr);
        fclose(fp);
        free(heap_path);
        exit(1);
    }
    long sz = ftell(fp);
    if (sz < 0L) {
        int err = errno;
        fprintf(
            stderr,
            "aware file_read error at %s:%d: failed to determine size of '%s': %s\n",
            file,
            line,
            cpath,
            strerror(err)
        );
        fflush(stderr);
        fclose(fp);
        free(heap_path);
        exit(1);
    }
    if (fseek(fp, 0L, SEEK_SET) != 0) {
        int err = errno;
        fprintf(
            stderr,
            "aware file_read error at %s:%d: failed to rewind '%s': %s\n",
            file,
            line,
            cpath,
            strerror(err)
        );
        fflush(stderr);
        fclose(fp);
        free(heap_path);
        exit(1);
    }
    size_t byte_len = (size_t)sz;
    char *buf = aware_loan_alloc(byte_len + 1u, file, line);
    if (byte_len > 0u) {
        size_t nread = fread(buf, 1u, byte_len, fp);
        if (nread != byte_len && ferror(fp)) {
            int err = errno;
            fprintf(
                stderr,
                "aware file_read error at %s:%d: failed to read '%s': %s\n",
                file,
                line,
                cpath,
                strerror(err)
            );
            fflush(stderr);
            fclose(fp);
            free(heap_path);
            exit(1);
        }
        byte_len = nread;
    }
    buf[byte_len] = '\0';
    fclose(fp);
    free(heap_path);
    AwareString out;
    out.ptr = buf;
    out.len = byte_len;
    return out;
}

static inline void aware_file_write(AwareString path, AwareString content, const char *file, int line) {
    char stack_path[1024];
    char *heap_path = NULL;
    char *cpath = stack_path;
    if (path.len >= sizeof(stack_path)) {
        heap_path = (char *)malloc(path.len + 1u);
        if (heap_path == NULL) {
            fprintf(
                stderr,
                "aware file_write allocation failed at %s:%d: out of memory requesting %zu bytes for path\n",
                file,
                line,
                path.len + 1u
            );
            fflush(stderr);
            exit(1);
        }
        cpath = heap_path;
    }
    if (path.len > 0u) {
        memcpy(cpath, path.ptr, path.len);
    }
    cpath[path.len] = '\0';

    FILE *fp = fopen(cpath, "wb");
    if (fp == NULL) {
        int err = errno;
        fprintf(
            stderr,
            "aware file_write error at %s:%d: failed to open '%s': %s\n",
            file,
            line,
            cpath,
            strerror(err)
        );
        fflush(stderr);
        free(heap_path);
        exit(1);
    }
    if (content.len > 0u) {
        size_t written = fwrite(content.ptr, 1u, content.len, fp);
        if (written != content.len) {
            int err = errno;
            fprintf(
                stderr,
                "aware file_write error at %s:%d: failed to write '%s': %s\n",
                file,
                line,
                cpath,
                strerror(err)
            );
            fflush(stderr);
            fclose(fp);
            free(heap_path);
            exit(1);
        }
    }
    if (fclose(fp) != 0) {
        int err = errno;
        fprintf(
            stderr,
            "aware file_write error at %s:%d: failed to close '%s': %s\n",
            file,
            line,
            cpath,
            strerror(err)
        );
        fflush(stderr);
        free(heap_path);
        exit(1);
    }
    free(heap_path);
}

static inline void aware_file_write_bytes(
    AwareString path,
    const int64_t *data,
    size_t len,
    const char *file,
    int line
) {
    for (size_t i = 0u; i < len; ++i) {
        if (data[i] < 0LL || data[i] > 255LL) {
            fprintf(
                stderr,
                "aware file_write_bytes bounds error at %s:%d: byte at index %zu has invalid value %" PRId64 " (expected 0..255)\n",
                file,
                line,
                i,
                data[i]
            );
            fflush(stderr);
            exit(1);
        }
    }

    char stack_path[1024];
    char *heap_path = NULL;
    char *cpath = stack_path;
    if (path.len >= sizeof(stack_path)) {
        heap_path = (char *)malloc(path.len + 1u);
        if (heap_path == NULL) {
            fprintf(
                stderr,
                "aware file_write_bytes allocation failed at %s:%d: out of memory requesting %zu bytes for path\n",
                file,
                line,
                path.len + 1u
            );
            fflush(stderr);
            exit(1);
        }
        cpath = heap_path;
    }
    if (path.len > 0u) {
        memcpy(cpath, path.ptr, path.len);
    }
    cpath[path.len] = '\0';

    FILE *fp = fopen(cpath, "wb");
    if (fp == NULL) {
        int err = errno;
        fprintf(
            stderr,
            "aware file_write_bytes error at %s:%d: failed to open '%s': %s\n",
            file,
            line,
            cpath,
            strerror(err)
        );
        fflush(stderr);
        free(heap_path);
        exit(1);
    }

    unsigned char chunk[4096];
    size_t offset = 0u;
    while (offset < len) {
        size_t n = len - offset;
        if (n > sizeof(chunk)) {
            n = sizeof(chunk);
        }
        for (size_t j = 0u; j < n; ++j) {
            chunk[j] = (unsigned char)data[offset + j];
        }
        size_t written = fwrite(chunk, 1u, n, fp);
        if (written != n) {
            int err = errno;
            fprintf(
                stderr,
                "aware file_write_bytes error at %s:%d: failed to write '%s': %s\n",
                file,
                line,
                cpath,
                strerror(err)
            );
            fflush(stderr);
            fclose(fp);
            free(heap_path);
            exit(1);
        }
        offset += n;
    }

    if (fclose(fp) != 0) {
        int err = errno;
        fprintf(
            stderr,
            "aware file_write_bytes error at %s:%d: failed to close '%s': %s\n",
            file,
            line,
            cpath,
            strerror(err)
        );
        fflush(stderr);
        free(heap_path);
        exit(1);
    }
    free(heap_path);
}

"#,
        );
    }

    fn emit_fixed_str_runtime(&mut self) {
        if self.fixed_str_caps.is_empty() {
            return;
        }
        self.out
            .push_str("/* === Stage 4.3a2: Fixed-Size Persistent Strings (`Str<N>`) === */\n");
        let caps = self.fixed_str_caps.clone();
        for cap in caps {
            let _ = writeln!(self.out, "typedef struct {{");
            let _ = writeln!(self.out, "    char data[{}u];", cap + 1);
            let _ = writeln!(self.out, "    size_t len;");
            let _ = writeln!(self.out, "}} AwareStr_{cap};\n");

            let _ = writeln!(
                self.out,
                "static inline AwareStr_{cap} aware_fstr_make_{cap}(AwareString src, const char *target_name, const char *file, int line) {{"
            );
            let _ = writeln!(self.out, "    AwareStr_{cap} out;");
            let _ = writeln!(
                self.out,
                "    aware_fstr_copy_checked(out.data, &out.len, {cap}u, src, target_name, file, line);"
            );
            let _ = writeln!(self.out, "    return out;");
            let _ = writeln!(self.out, "}}\n");

            let _ = writeln!(
                self.out,
                "static inline AwareString aware_fstr_view_{cap}(const AwareStr_{cap} *s) {{"
            );
            let _ = writeln!(self.out, "    AwareString v;");
            let _ = writeln!(self.out, "    v.ptr = s->data;");
            let _ = writeln!(self.out, "    v.len = s->len;");
            let _ = writeln!(self.out, "    return v;");
            let _ = writeln!(self.out, "}}\n");
        }
    }

    fn emit_list_bounds_helper(&mut self) {
        if self.list_elem_types.is_empty() {
            return;
        }
        self.out.push_str(
            r#"/* === Stage 4.3b: Typed Dynamic List<T> Runtime (Bounds-Checked) === */
static inline _Noreturn void aware_bounds_fail(const char *op, int64_t index, size_t len, const char *file, int line) {
    static char buf[320];
    snprintf(
        buf,
        sizeof(buf),
        "%s index out of bounds at line %d (%s:%d, index=%" PRId64 ", len=%" PRIu64 ")",
        op,
        line,
        file,
        line,
        index,
        (uint64_t)len
    );
    if (aware_try_top != NULL) {
        aware_try_top->error_msg = aware_str(buf);
        longjmp(aware_try_top->env, 1);
    }
    fprintf(stderr, "aware fatal bounds error: %s\n", buf);
    fflush(stderr);
    exit(1);
}

"#,
        );
    }

    fn resolve_array_len(&self, len: &ArrayLen) -> usize {
        resolve_array_len_map(len, &self.const_int_values)
    }

    fn resolve_type(&self, ty: &Type) -> Type {
        match ty {
            Type::FixedStr(len) => Type::FixedStr(ArrayLen::Lit(self.resolve_array_len(len))),
            Type::List(inner) => Type::List(Box::new(self.resolve_type(inner))),
            Type::Array(inner, len) => Type::Array(
                Box::new(self.resolve_type(inner)),
                ArrayLen::Lit(self.resolve_array_len(len)),
            ),
            Type::Slice(inner) => Type::Slice(Box::new(self.resolve_type(inner))),
            other => other.clone(),
        }
    }

    fn type_references_user_def(&self, ty: &Type) -> bool {
        match ty {
            Type::Named(n) => self.struct_names.contains(n) || self.enum_names.contains(n),
            Type::List(inner) | Type::Array(inner, _) | Type::Slice(inner) => {
                self.type_references_user_def(inner)
            }
            _ => false,
        }
    }

    fn collect_all_array_types(
        &mut self,
        program: &'a Program,
        bridge_modules: &'a [(String, Program)],
    ) {
        let mut seen: HashSet<String> = HashSet::new();
        for (_, bprog) in bridge_modules {
            self.collect_array_types_in_program(bprog, &mut seen);
        }
        self.collect_array_types_in_program(program, &mut seen);
    }

    fn register_array_type_in_ty(&mut self, ty: &Type, seen: &mut HashSet<String>) {
        match ty {
            Type::FixedStr(len) => {
                let cap = self.resolve_array_len(len);
                if !self.fixed_str_caps.contains(&cap) {
                    self.fixed_str_caps.push(cap);
                }
            }
            Type::Array(inner, len) => {
                self.register_array_type_in_ty(inner, seen);
                let n = self.resolve_array_len(len);
                let resolved_inner = self.resolve_type(inner);
                let key = format!(
                    "{}_{}",
                    c_type_suffix(&resolved_inner, &self.const_int_values),
                    n
                );
                if seen.insert(key) {
                    self.array_types.push((resolved_inner, n));
                }
            }
            Type::Slice(inner) => {
                self.register_array_type_in_ty(inner, seen);
                let resolved_inner = self.resolve_type(inner);
                let key = format!(
                    "slice_{}",
                    c_type_suffix(&resolved_inner, &self.const_int_values)
                );
                if seen.insert(key) {
                    self.slice_elem_types.push(resolved_inner);
                }
            }
            Type::List(inner) => self.register_array_type_in_ty(inner, seen),
            _ => {}
        }
    }

    fn collect_array_types_in_program(&mut self, prog: &'a Program, seen: &mut HashSet<String>) {
        for item in &prog.items {
            match item {
                Item::Import(_) | Item::Const(_) => {}
                Item::Component(c) | Item::LeaseComponent(c) => {
                    for f in &c.fields {
                        self.register_array_type_in_ty(&f.ty, seen);
                    }
                }
                Item::Struct(s) => {
                    for f in &s.fields {
                        self.register_array_type_in_ty(&f.ty, seen);
                    }
                }
                Item::Enum(e) => {
                    for v in &e.variants {
                        if let Some(pty) = &v.payload {
                            self.register_array_type_in_ty(pty, seen);
                        }
                    }
                }
                Item::ExternFn(e) => {
                    for p in &e.params {
                        self.register_array_type_in_ty(&p.ty, seen);
                    }
                    self.register_array_type_in_ty(&e.return_type, seen);
                }
                Item::Fn(f) => {
                    for p in &f.params {
                        self.register_array_type_in_ty(&p.ty, seen);
                    }
                    self.register_array_type_in_ty(&f.return_type, seen);
                    self.var_scopes.clear();
                    let mut root = HashMap::new();
                    for p in &f.params {
                        root.insert(p.name.clone(), self.resolve_type(&p.ty));
                    }
                    self.var_scopes.push(root);
                    self.collect_array_types_in_block(&f.body, seen);
                    self.var_scopes.clear();
                }
            }
        }
    }

    fn collect_array_types_in_block(&mut self, block: &Block, seen: &mut HashSet<String>) {
        self.var_scopes.push(HashMap::new());
        for stmt in &block.stmts {
            self.collect_array_types_in_stmt(stmt, seen);
        }
        self.var_scopes.pop();
    }

    fn collect_array_types_in_stmt(&mut self, stmt: &Stmt, seen: &mut HashSet<String>) {
        match stmt {
            Stmt::Let {
                name, ty, value, ..
            } => {
                if let Some(t) = ty {
                    self.register_array_type_in_ty(t, seen);
                }
                self.collect_array_types_in_expr(value, seen);
                let resolved = ty
                    .as_ref()
                    .map(|t| self.resolve_type(t))
                    .or_else(|| self.infer_expr_type(value));
                if let Some(t) = resolved {
                    self.register_array_type_in_ty(&t, seen);
                    if let Some(top) = self.var_scopes.last_mut() {
                        top.insert(name.clone(), t);
                    }
                }
            }
            Stmt::Assign { target, value, .. } => {
                self.collect_array_types_in_expr(target, seen);
                self.collect_array_types_in_expr(value, seen);
            }
            Stmt::IfAlive {
                target,
                then_branch,
                else_branch,
                ..
            } => {
                self.collect_array_types_in_expr(target, seen);
                self.collect_array_types_in_block(then_branch, seen);
                self.collect_array_types_in_block(else_branch, seen);
            }
            Stmt::If {
                condition,
                then_branch,
                else_branch,
                ..
            } => {
                self.collect_array_types_in_expr(condition, seen);
                self.collect_array_types_in_block(then_branch, seen);
                if let Some(eb) = else_branch {
                    match eb {
                        ElseBranch::Block(b) => self.collect_array_types_in_block(b, seen),
                        ElseBranch::If(nested) => self.collect_array_types_in_stmt(nested, seen),
                    }
                }
            }
            Stmt::While {
                condition, body, ..
            } => {
                self.collect_array_types_in_expr(condition, seen);
                self.collect_array_types_in_block(body, seen);
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            }
            | Stmt::ParallelFor {
                var,
                start,
                end,
                body,
                ..
            } => {
                self.collect_array_types_in_expr(start, seen);
                self.collect_array_types_in_expr(end, seen);
                self.var_scopes.push(HashMap::new());
                if let Some(top) = self.var_scopes.last_mut() {
                    top.insert(var.clone(), Type::Int);
                }
                for s in &body.stmts {
                    self.collect_array_types_in_stmt(s, seen);
                }
                self.var_scopes.pop();
            }
            Stmt::Match {
                scrutinee, arms, ..
            } => {
                self.collect_array_types_in_expr(scrutinee, seen);
                for arm in arms {
                    self.var_scopes.push(HashMap::new());
                    if let Some(binding) = &arm.binding {
                        if let Some(Some(pty)) = self
                            .enum_variants
                            .get(&(arm.enum_name.clone(), arm.variant_name.clone()))
                            .cloned()
                        {
                            let rty = self.resolve_type(&pty);
                            if let Some(top) = self.var_scopes.last_mut() {
                                top.insert(binding.clone(), rty);
                            }
                        }
                    }
                    for s in &arm.body.stmts {
                        self.collect_array_types_in_stmt(s, seen);
                    }
                    self.var_scopes.pop();
                }
            }
            Stmt::TryCatch {
                try_block,
                catch_binding,
                catch_block,
                ..
            } => {
                self.collect_array_types_in_block(try_block, seen);
                if let Some(cb) = catch_block {
                    self.var_scopes.push(HashMap::new());
                    if let Some(binding) = catch_binding {
                        if let Some(top) = self.var_scopes.last_mut() {
                            top.insert(binding.clone(), Type::String);
                        }
                    }
                    for s in &cb.stmts {
                        self.collect_array_types_in_stmt(s, seen);
                    }
                    self.var_scopes.pop();
                }
            }
            Stmt::Brief { body, .. } | Stmt::Loan { body, .. } | Stmt::Mock { body, .. } => {
                self.collect_array_types_in_block(body, seen);
            }
            Stmt::Forall { params, body, .. } => {
                self.var_scopes.push(HashMap::new());
                for p in params {
                    let resolved = self.resolve_type(&p.ty);
                    if let Some(top) = self.var_scopes.last_mut() {
                        top.insert(p.name.clone(), resolved);
                    }
                }
                for s in &body.stmts {
                    self.collect_array_types_in_stmt(s, seen);
                }
                self.var_scopes.pop();
            }
            Stmt::Return { value, .. } => {
                if let Some(e) = value {
                    self.collect_array_types_in_expr(e, seen);
                }
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::Fail { message, .. } => {
                if let Some(e) = message {
                    self.collect_array_types_in_expr(e, seen);
                }
            }
            Stmt::Expr { expr, .. } => self.collect_array_types_in_expr(expr, seen),
        }
    }

    fn collect_array_types_in_expr(&mut self, expr: &Expr, seen: &mut HashSet<String>) {
        match expr {
            Expr::ArrayLit { elements, .. } => {
                for e in elements {
                    self.collect_array_types_in_expr(e, seen);
                }
                if let Some(t) = self.infer_expr_type(expr) {
                    self.register_array_type_in_ty(&t, seen);
                }
            }
            Expr::StrFrom { len, value, .. } => {
                self.register_array_type_in_ty(&Type::FixedStr(len.clone()), seen);
                self.collect_array_types_in_expr(value, seen);
            }
            Expr::ArrayRepeat { value, .. } => {
                self.collect_array_types_in_expr(value, seen);
                if let Some(t) = self.infer_expr_type(expr) {
                    self.register_array_type_in_ty(&t, seen);
                }
            }
            Expr::ListNew {
                elem_ty: Some(t), ..
            } => {
                self.register_array_type_in_ty(t, seen);
            }
            Expr::StructLit { fields, .. } => {
                for (_, val, _) in fields {
                    self.collect_array_types_in_expr(val, seen);
                }
            }
            Expr::Unary { operand, .. }
            | Expr::Cast { expr: operand, .. }
            | Expr::Alive { target: operand, .. }
            | Expr::FieldAccess {
                object: operand, ..
            } => self.collect_array_types_in_expr(operand, seen),
            Expr::Binary { left, right, .. } => {
                self.collect_array_types_in_expr(left, seen);
                self.collect_array_types_in_expr(right, seen);
            }
            Expr::Index { object, index, .. } => {
                self.collect_array_types_in_expr(object, seen);
                self.collect_array_types_in_expr(index, seen);
            }
            Expr::Call { callee, args, .. } => {
                self.collect_array_types_in_expr(callee, seen);
                for a in args {
                    self.collect_array_types_in_expr(a, seen);
                }
            }
            Expr::IntLit(_, _)
            | Expr::FloatLit(_, _)
            | Expr::BoolLit(_, _)
            | Expr::StringLit(_, _)
            | Expr::Ident(_, _)
            | Expr::Path { .. }
            | Expr::ListNew { elem_ty: None, .. } => {}
        }
    }

    fn emit_single_array_runtime(&mut self, elem_ty: &Type, len: usize) {
        let suffix = c_type_suffix(elem_ty, &self.const_int_values);
        let c_elem = self.c_type(elem_ty);
        let _ = writeln!(self.out, "typedef struct {{");
        let _ = writeln!(self.out, "    {c_elem} data[{len}];");
        let _ = writeln!(self.out, "}} AwareArray_{suffix}_{len};\n");

        let _ = writeln!(
            self.out,
            "static inline AwareArray_{suffix}_{len} aware_arr_repeat_{suffix}_{len}({c_elem} val) {{"
        );
        let _ = writeln!(self.out, "    AwareArray_{suffix}_{len} arr;");
        let _ = writeln!(self.out, "    for (size_t i = 0u; i < {len}u; ++i) {{");
        let _ = writeln!(self.out, "        arr.data[i] = val;");
        let _ = writeln!(self.out, "    }}");
        let _ = writeln!(self.out, "    return arr;");
        let _ = writeln!(self.out, "}}\n");
    }

    fn emit_primitive_arrays_and_lists(
        &mut self,
        emitted_arrays: &mut HashSet<String>,
        emitted_lists: &mut HashSet<String>,
    ) {
        let arrs: Vec<(Type, usize)> = self
            .array_types
            .iter()
            .filter(|(t, _)| !self.type_references_user_def(t))
            .cloned()
            .collect();
        for (elem_ty, len) in arrs {
            self.emit_container_deps(&elem_ty, emitted_arrays, emitted_lists);
            let key = format!("{}_{}", c_type_suffix(&elem_ty, &self.const_int_values), len);
            if emitted_arrays.insert(key) {
                self.emit_single_array_runtime(&elem_ty, len);
            }
        }

        let lists: Vec<Type> = self
            .list_elem_types
            .iter()
            .filter(|t| !self.type_references_user_def(t))
            .cloned()
            .collect();
        for elem_ty in lists {
            self.emit_container_deps(&elem_ty, emitted_arrays, emitted_lists);
            let suffix = c_type_suffix(&elem_ty, &self.const_int_values);
            if emitted_lists.insert(suffix) {
                self.emit_single_list_runtime(&elem_ty);
            }
        }
    }

    fn emit_container_deps(
        &mut self,
        ty: &Type,
        emitted_arrays: &mut HashSet<String>,
        emitted_lists: &mut HashSet<String>,
    ) {
        match ty {
            Type::Array(inner, len) => {
                self.emit_container_deps(inner, emitted_arrays, emitted_lists);
                let n = self.resolve_array_len(len);
                let key = format!("{}_{}", c_type_suffix(inner, &self.const_int_values), n);
                if emitted_arrays.insert(key) {
                    self.emit_single_array_runtime(inner, n);
                }
            }
            Type::List(inner) => {
                self.emit_container_deps(inner, emitted_arrays, emitted_lists);
                let suffix = c_type_suffix(inner, &self.const_int_values);
                if emitted_lists.insert(suffix) {
                    self.emit_single_list_runtime(inner);
                }
            }
            _ => {}
        }
    }

    /// Emits all user-defined stack-allocated value `struct`s and tagged-union
    /// `enum`s in topological dependency order (before SoA tables and function
    /// prototypes) so nested structs/enums/arrays compile cleanly in C11 regardless of
    /// declaration order.
    fn emit_user_structs_and_enums(
        &mut self,
        emitted_arrays: &mut HashSet<String>,
        emitted_lists: &mut HashSet<String>,
    ) {
        if self.user_structs.is_empty() && self.user_enums.is_empty() {
            return;
        }
        self.out
            .push_str("/* === Stage 4.3c: User-Defined Stack Value Structs & Tagged-Union Enums === */\n");

        let struct_map: HashMap<String, &'a StructDecl> = self
            .user_structs
            .iter()
            .map(|&s| (s.name.clone(), s))
            .collect();
        let enum_map: HashMap<String, &'a EnumDecl> = self
            .user_enums
            .iter()
            .map(|&e| (e.name.clone(), e))
            .collect();

        let mut emitted_types: HashSet<String> = HashSet::new();
        let mut visiting: HashSet<String> = HashSet::new();

        let struct_names_order: Vec<String> =
            self.user_structs.iter().map(|s| s.name.clone()).collect();
        for name in struct_names_order {
            self.emit_user_type_topo(
                &name,
                &struct_map,
                &enum_map,
                &mut emitted_types,
                &mut visiting,
                emitted_arrays,
                emitted_lists,
            );
        }

        let enum_names_order: Vec<String> =
            self.user_enums.iter().map(|e| e.name.clone()).collect();
        for name in enum_names_order {
            self.emit_user_type_topo(
                &name,
                &struct_map,
                &enum_map,
                &mut emitted_types,
                &mut visiting,
                emitted_arrays,
                emitted_lists,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_type_dependencies_topo(
        &mut self,
        ty: &Type,
        struct_map: &HashMap<String, &'a StructDecl>,
        enum_map: &HashMap<String, &'a EnumDecl>,
        emitted_types: &mut HashSet<String>,
        visiting: &mut HashSet<String>,
        emitted_arrays: &mut HashSet<String>,
        emitted_lists: &mut HashSet<String>,
    ) {
        match ty {
            Type::Named(dep) => {
                if struct_map.contains_key(dep) || enum_map.contains_key(dep) {
                    self.emit_user_type_topo(
                        dep,
                        struct_map,
                        enum_map,
                        emitted_types,
                        visiting,
                        emitted_arrays,
                        emitted_lists,
                    );
                }
            }
            Type::Array(inner, len) => {
                self.emit_type_dependencies_topo(
                    inner,
                    struct_map,
                    enum_map,
                    emitted_types,
                    visiting,
                    emitted_arrays,
                    emitted_lists,
                );
                let n = self.resolve_array_len(len);
                let key = format!("{}_{}", c_type_suffix(inner, &self.const_int_values), n);
                if emitted_arrays.insert(key) {
                    self.emit_single_array_runtime(inner, n);
                }
            }
            Type::List(inner) => {
                self.emit_type_dependencies_topo(
                    inner,
                    struct_map,
                    enum_map,
                    emitted_types,
                    visiting,
                    emitted_arrays,
                    emitted_lists,
                );
                let suffix = c_type_suffix(inner, &self.const_int_values);
                if emitted_lists.insert(suffix) {
                    self.emit_single_list_runtime(inner);
                }
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_user_type_topo(
        &mut self,
        name: &str,
        struct_map: &HashMap<String, &'a StructDecl>,
        enum_map: &HashMap<String, &'a EnumDecl>,
        emitted_types: &mut HashSet<String>,
        visiting: &mut HashSet<String>,
        emitted_arrays: &mut HashSet<String>,
        emitted_lists: &mut HashSet<String>,
    ) {
        if emitted_types.contains(name) || !visiting.insert(name.to_string()) {
            return;
        }

        if let Some(&s) = struct_map.get(name) {
            for field in &s.fields {
                self.emit_type_dependencies_topo(
                    &field.ty,
                    struct_map,
                    enum_map,
                    emitted_types,
                    visiting,
                    emitted_arrays,
                    emitted_lists,
                );
            }
            let _ = writeln!(self.out, "typedef struct {{");
            if s.fields.is_empty() {
                let _ = writeln!(self.out, "    int _aware_empty_struct;");
            } else {
                for field in &s.fields {
                    let c_ty = self.c_type(&field.ty);
                    let _ = writeln!(self.out, "    {c_ty} f_{};", field.name);
                }
            }
            let _ = writeln!(self.out, "}} AwareStruct_{};\n", s.name);
        } else if let Some(&e) = enum_map.get(name) {
            for v in &e.variants {
                if let Some(pty) = &v.payload {
                    self.emit_type_dependencies_topo(
                        pty,
                        struct_map,
                        enum_map,
                        emitted_types,
                        visiting,
                        emitted_arrays,
                        emitted_lists,
                    );
                }
            }
            let _ = writeln!(self.out, "typedef enum {{");
            for (idx, v) in e.variants.iter().enumerate() {
                let comma = if idx + 1 < e.variants.len() { "," } else { "" };
                let _ = writeln!(
                    self.out,
                    "    AWARE_TAG_{}_{} = {idx}{comma}",
                    e.name, v.name
                );
            }
            let _ = writeln!(self.out, "}} AwareTag_{};\n", e.name);

            let _ = writeln!(self.out, "typedef struct {{");
            let _ = writeln!(self.out, "    AwareTag_{} tag;", e.name);
            let _ = writeln!(self.out, "    union {{");
            let _ = writeln!(self.out, "        int _aware_empty_unit;");
            for v in &e.variants {
                if let Some(pty) = &v.payload {
                    let c_ty = self.c_type(pty);
                    let _ = writeln!(self.out, "        {c_ty} v_{};", v.name);
                }
            }
            let _ = writeln!(self.out, "    }} payload;");
            let _ = writeln!(self.out, "}} AwareEnum_{};\n", e.name);

            // Emit type-safe equality helper for `==` / `!=` on enum values.
            let has_payload = e.variants.iter().any(|v| v.payload.is_some());
            let _ = writeln!(
                self.out,
                "static inline bool aware_enum_eq_{0}(AwareEnum_{0} a, AwareEnum_{0} b) {{",
                e.name
            );
            if !has_payload {
                let _ = writeln!(self.out, "    return a.tag == b.tag;");
            } else {
                let _ = writeln!(self.out, "    if (a.tag != b.tag) {{ return false; }}");
                let _ = writeln!(self.out, "    switch (a.tag) {{");
                for v in &e.variants {
                    if let Some(pty) = &v.payload {
                        let cmp = match pty {
                            Type::String => {
                                format!("aware_str_eq(a.payload.v_{0}, b.payload.v_{0})", v.name)
                            }
                            Type::Int | Type::Float | Type::Bool => {
                                format!("a.payload.v_{0} == b.payload.v_{0}", v.name)
                            }
                            Type::Named(n) if self.enum_names.contains(n) => {
                                format!("aware_enum_eq_{n}(a.payload.v_{0}, b.payload.v_{0})", v.name)
                            }
                            _ => format!(
                                "memcmp(&a.payload.v_{0}, &b.payload.v_{0}, sizeof(a.payload.v_{0})) == 0",
                                v.name
                            ),
                        };
                        let _ = writeln!(
                            self.out,
                            "        case AWARE_TAG_{}_{}: return {cmp};",
                            e.name, v.name
                        );
                    } else {
                        let _ = writeln!(
                            self.out,
                            "        case AWARE_TAG_{}_{}: return true;",
                            e.name, v.name
                        );
                    }
                }
                let _ = writeln!(self.out, "        default: return true;");
                let _ = writeln!(self.out, "    }}");
            }
            let _ = writeln!(self.out, "}}\n");
        }

        visiting.remove(name);
        emitted_types.insert(name.to_string());
    }

    fn emit_remaining_arrays_and_lists(
        &mut self,
        emitted_arrays: &mut HashSet<String>,
        emitted_lists: &mut HashSet<String>,
    ) {
        let arrs: Vec<(Type, usize)> = self.array_types.clone();
        for (elem_ty, len) in arrs {
            self.emit_container_deps(&elem_ty, emitted_arrays, emitted_lists);
            let key = format!("{}_{}", c_type_suffix(&elem_ty, &self.const_int_values), len);
            if emitted_arrays.insert(key) {
                self.emit_single_array_runtime(&elem_ty, len);
            }
        }

        let lists: Vec<Type> = self.list_elem_types.clone();
        for elem_ty in lists {
            self.emit_container_deps(&elem_ty, emitted_arrays, emitted_lists);
            let suffix = c_type_suffix(&elem_ty, &self.const_int_values);
            if emitted_lists.insert(suffix) {
                self.emit_single_list_runtime(&elem_ty);
            }
        }
    }

    fn emit_slice_types(&mut self) {
        if self.slice_elem_types.is_empty() {
            return;
        }
        let slices = self.slice_elem_types.clone();
        for elem_ty in slices {
            let suffix = c_type_suffix(&elem_ty, &self.const_int_values);
            let c_elem = self.c_type(&elem_ty);
            let _ = writeln!(self.out, "#ifndef AWARE_CONST_SLICE_{suffix}_DEFINED");
            let _ = writeln!(self.out, "#define AWARE_CONST_SLICE_{suffix}_DEFINED");
            let _ = writeln!(self.out, "typedef struct {{");
            let _ = writeln!(self.out, "    const {c_elem} *ptr;");
            let _ = writeln!(self.out, "    int64_t len;");
            let _ = writeln!(self.out, "}} AwareConstSlice_{suffix};");
            let _ = writeln!(self.out, "#endif\n");
            let _ = writeln!(self.out, "#ifndef AWARE_SLICE_{suffix}_DEFINED");
            let _ = writeln!(self.out, "#define AWARE_SLICE_{suffix}_DEFINED");
            let _ = writeln!(self.out, "typedef struct {{");
            let _ = writeln!(self.out, "    {c_elem} *ptr;");
            let _ = writeln!(self.out, "    int64_t len;");
            let _ = writeln!(self.out, "}} AwareSlice_{suffix};");
            let _ = writeln!(self.out, "#endif\n");
        }
    }

    fn emit_single_list_runtime(&mut self, elem_ty: &Type) {
        let suffix = c_type_suffix(elem_ty, &self.const_int_values);
        let c_elem = self.c_type(elem_ty);
        let display_ty = elem_ty.to_string();

        let _ = writeln!(self.out, "typedef struct {{");
        let _ = writeln!(self.out, "    {c_elem} *data;");
        let _ = writeln!(self.out, "    size_t len;");
        let _ = writeln!(self.out, "    size_t cap;");
        let _ = writeln!(self.out, "}} AwareList_{suffix};\n");

        let _ = writeln!(
            self.out,
            "static inline AwareList_{suffix} aware_list_{suffix}_new(void) {{"
        );
        let _ = writeln!(self.out, "    AwareList_{suffix} list;");
        let _ = writeln!(self.out, "    list.data = NULL;");
        let _ = writeln!(self.out, "    list.len = 0u;");
        let _ = writeln!(self.out, "    list.cap = 0u;");
        let _ = writeln!(self.out, "    return list;");
        let _ = writeln!(self.out, "}}\n");

        let _ = writeln!(
            self.out,
            "static inline void aware_list_{suffix}_push(AwareList_{suffix} *list, {c_elem} val) {{"
        );
        let _ = writeln!(self.out, "    if (list->len >= list->cap) {{");
        let _ = writeln!(
            self.out,
            "        size_t new_cap = (list->cap == 0u) ? 8u : (list->cap * 2u);"
        );
        let _ = writeln!(
            self.out,
            "        {c_elem} *new_data = ({c_elem} *)realloc(list->data, new_cap * sizeof({c_elem}));"
        );
        let _ = writeln!(self.out, "        if (new_data == NULL) {{");
        let _ = writeln!(
            self.out,
            "            aware_fail(aware_str(\"List<{display_ty}> out of memory\"));"
        );
        let _ = writeln!(self.out, "        }}");
        let _ = writeln!(self.out, "        list->data = new_data;");
        let _ = writeln!(self.out, "        list->cap = new_cap;");
        let _ = writeln!(self.out, "    }}");
        let _ = writeln!(self.out, "    list->data[list->len++] = val;");
        let _ = writeln!(self.out, "}}\n");

        let _ = writeln!(
            self.out,
            "static inline {c_elem} aware_list_{suffix}_get(const AwareList_{suffix} *list, int64_t index, const char *file, int line) {{"
        );
        let _ = writeln!(
            self.out,
            "    if (index < 0 || (size_t)index >= list->len) {{"
        );
        let _ = writeln!(
            self.out,
            "        aware_bounds_fail(\"List<{display_ty}>.get\", index, list->len, file, line);"
        );
        let _ = writeln!(self.out, "    }}");
        let _ = writeln!(self.out, "    return list->data[(size_t)index];");
        let _ = writeln!(self.out, "}}\n");

        let _ = writeln!(
            self.out,
            "static inline void aware_list_{suffix}_set(AwareList_{suffix} *list, int64_t index, {c_elem} val, const char *file, int line) {{"
        );
        let _ = writeln!(
            self.out,
            "    if (index < 0 || (size_t)index >= list->len) {{"
        );
        let _ = writeln!(
            self.out,
            "        aware_bounds_fail(\"List<{display_ty}>.set\", index, list->len, file, line);"
        );
        let _ = writeln!(self.out, "    }}");
        let _ = writeln!(self.out, "    list->data[(size_t)index] = val;");
        let _ = writeln!(self.out, "}}\n");

        let _ = writeln!(
            self.out,
            "static inline int64_t aware_list_{suffix}_len(const AwareList_{suffix} *list) {{"
        );
        let _ = writeln!(self.out, "    return (int64_t)list->len;");
        let _ = writeln!(self.out, "}}\n");

        let _ = writeln!(
            self.out,
            "static inline void aware_list_{suffix}_clear(AwareList_{suffix} *list) {{"
        );
        let _ = writeln!(self.out, "    list->len = 0u;");
        let _ = writeln!(self.out, "}}\n");
        if suffix == "Int" {
            let _ = writeln!(
                self.out,
                "static inline void aware_file_write_bytes_list(AwareString path, AwareList_Int list, const char *file, int line) {{"
            );
            let _ = writeln!(
                self.out,
                "    aware_file_write_bytes(path, list.data, list.len, file, line);"
            );
            let _ = writeln!(self.out, "}}\n");
            self.out.push_str(
                r#"static inline AwareList_Int aware_file_read_bytes(AwareString path, const char *file, int line) {
    char stack_path[1024];
    char *heap_path = NULL;
    char *cpath = stack_path;
    if (path.len >= sizeof(stack_path)) {
        heap_path = (char *)malloc(path.len + 1u);
        if (heap_path == NULL) {
            fprintf(
                stderr,
                "aware file_read_bytes allocation failed at %s:%d: out of memory requesting %zu bytes for path\n",
                file,
                line,
                path.len + 1u
            );
            fflush(stderr);
            exit(1);
        }
        cpath = heap_path;
    }
    if (path.len > 0u) {
        memcpy(cpath, path.ptr, path.len);
    }
    cpath[path.len] = '\0';

    FILE *fp = fopen(cpath, "rb");
    if (fp == NULL) {
        int err = errno;
        fprintf(
            stderr,
            "aware file_read_bytes error at %s:%d: failed to open '%s': %s\n",
            file,
            line,
            cpath,
            strerror(err)
        );
        fflush(stderr);
        free(heap_path);
        exit(1);
    }
    if (fseek(fp, 0L, SEEK_END) != 0) {
        int err = errno;
        fprintf(
            stderr,
            "aware file_read_bytes error at %s:%d: failed to seek '%s': %s\n",
            file,
            line,
            cpath,
            strerror(err)
        );
        fflush(stderr);
        fclose(fp);
        free(heap_path);
        exit(1);
    }
    long sz = ftell(fp);
    if (sz < 0L) {
        int err = errno;
        fprintf(
            stderr,
            "aware file_read_bytes error at %s:%d: failed to determine size of '%s': %s\n",
            file,
            line,
            cpath,
            strerror(err)
        );
        fflush(stderr);
        fclose(fp);
        free(heap_path);
        exit(1);
    }
    if (fseek(fp, 0L, SEEK_SET) != 0) {
        int err = errno;
        fprintf(
            stderr,
            "aware file_read_bytes error at %s:%d: failed to rewind '%s': %s\n",
            file,
            line,
            cpath,
            strerror(err)
        );
        fflush(stderr);
        fclose(fp);
        free(heap_path);
        exit(1);
    }
    size_t byte_len = (size_t)sz;
    AwareList_Int out = aware_list_Int_new();
    if (byte_len > 0u) {
        unsigned char *raw = (unsigned char *)malloc(byte_len);
        if (raw == NULL) {
            fprintf(
                stderr,
                "aware file_read_bytes allocation failed at %s:%d: out of memory requesting %zu bytes\n",
                file,
                line,
                byte_len
            );
            fflush(stderr);
            fclose(fp);
            free(heap_path);
            exit(1);
        }
        size_t nread = fread(raw, 1u, byte_len, fp);
        if (nread != byte_len && ferror(fp)) {
            int err = errno;
            fprintf(
                stderr,
                "aware file_read_bytes error at %s:%d: failed to read '%s': %s\n",
                file,
                line,
                cpath,
                strerror(err)
            );
            fflush(stderr);
            free(raw);
            fclose(fp);
            free(heap_path);
            exit(1);
        }
        if (nread > 0u) {
            out.data = (int64_t *)malloc(nread * sizeof(int64_t));
            if (out.data == NULL) {
                fprintf(
                    stderr,
                    "aware file_read_bytes allocation failed at %s:%d: out of memory requesting %zu bytes\n",
                    file,
                    line,
                    nread * sizeof(int64_t)
                );
                fflush(stderr);
                free(raw);
                fclose(fp);
                free(heap_path);
                exit(1);
            }
            for (size_t i = 0u; i < nread; ++i) {
                out.data[i] = (int64_t)raw[i];
            }
            out.len = nread;
            out.cap = nread;
        }
        free(raw);
    }
    fclose(fp);
    free(heap_path);
    return out;
}

"#,
            );
        }
    }

    fn emit_os_bridge_externs(&mut self) {
        if self.extern_fns.is_empty() {
            return;
        }
        self.out
            .push_str("/* === Stage 4.4: OS Bridge Extern Runtime Glue === */\n");

        let needs_cstr_dup = self.extern_fns.iter().any(|e| {
            matches!(
                e.name.as_str(),
                "aware_rt_read_file"
                    | "aware_rt_write_file"
                    | "aware_rt_file_exists"
                    | "aware_rt_exec"
            )
        });
        if needs_cstr_dup {
            self.out.push_str(
                r#"static inline char *aware_cstr_dup(AwareString s) {
    char *buf = (char *)malloc(s.len + 1u);
    if (buf == NULL) {
        aware_fail(aware_str("out of memory duplicating path string"));
    }
    if (s.len > 0u) {
        memcpy(buf, s.ptr, s.len);
    }
    buf[s.len] = '\0';
    return buf;
}

"#,
            );
        }

        let externs = self.extern_fns.clone();
        for ext in externs {
            match ext.name.as_str() {
                "aware_rt_log" => {
                    self.out.push_str(
                        r#"static inline int64_t aware_rt_log(AwareString tag, int64_t code) {
    printf("[aware] %.*s: %" PRId64 "\n", (int)tag.len, tag.ptr, code);
    fflush(stdout);
    return 0;
}

"#,
                    );
                }
                "aware_rt_println" => {
                    self.out.push_str(
                        r#"static inline void aware_rt_println(AwareString msg) {
    printf("%.*s\n", (int)msg.len, msg.ptr);
    fflush(stdout);
}

"#,
                    );
                }
                "aware_rt_file_exists" => {
                    self.out.push_str(
                        r#"static inline bool aware_rt_file_exists(AwareString path) {
    char *cpath = aware_cstr_dup(path);
    FILE *fp = fopen(cpath, "rb");
    free(cpath);
    if (fp != NULL) {
        fclose(fp);
        return true;
    }
    return false;
}

"#,
                    );
                }
                "aware_rt_read_file" => {
                    self.out.push_str(
                        r#"static inline AwareString aware_rt_read_file(AwareString path) {
    char *cpath = aware_cstr_dup(path);
    FILE *fp = fopen(cpath, "rb");
    free(cpath);
    if (fp == NULL) {
        static char err_buf[256];
        int show_len = (int)(path.len > 180u ? 180u : path.len);
        snprintf(err_buf, sizeof(err_buf), "fs_read failed: cannot open '%.*s'", show_len, path.ptr);
        aware_fail(aware_str(err_buf));
    }
    if (fseek(fp, 0, SEEK_END) != 0) {
        fclose(fp);
        aware_fail(aware_str("fs_read failed: fseek error"));
    }
    long sz = ftell(fp);
    if (sz < 0) {
        fclose(fp);
        aware_fail(aware_str("fs_read failed: ftell error"));
    }
    rewind(fp);
    char *buf = (char *)malloc((size_t)sz + 1u);
    if (buf == NULL) {
        fclose(fp);
        aware_fail(aware_str("fs_read failed: out of memory"));
    }
    size_t nread = fread(buf, 1u, (size_t)sz, fp);
    fclose(fp);
    buf[nread] = '\0';
    AwareString res;
    res.ptr = buf;
    res.len = nread;
    return res;
}

"#,
                    );
                }
                "aware_rt_write_file" => {
                    self.out.push_str(
                        r#"static inline bool aware_rt_write_file(AwareString path, AwareString content) {
    char *cpath = aware_cstr_dup(path);
    FILE *fp = fopen(cpath, "wb");
    free(cpath);
    if (fp == NULL) {
        static char err_buf[256];
        int show_len = (int)(path.len > 180u ? 180u : path.len);
        snprintf(err_buf, sizeof(err_buf), "fs_write failed: cannot open '%.*s'", show_len, path.ptr);
        aware_fail(aware_str(err_buf));
    }
    size_t written = 0u;
    if (content.len > 0u) {
        written = fwrite(content.ptr, 1u, content.len, fp);
    }
    int close_rc = fclose(fp);
    if (written != content.len || close_rc != 0) {
        aware_fail(aware_str("fs_write failed: short write or close error"));
    }
    return true;
}

"#,
                    );
                }
                "aware_rt_exec" => {
                    self.out.push_str(
                        r#"static inline int64_t aware_rt_exec(AwareString cmd) {
    char *ccmd = aware_cstr_dup(cmd);
    int rc = system(ccmd);
    free(ccmd);
    if (rc < 0) {
        aware_fail(aware_str("proc_exec failed: unable to spawn command"));
    }
#ifdef _WIN32
    return (int64_t)rc;
#else
    if ((rc & 0x7f) == 0) {
        return (int64_t)((rc >> 8) & 0xff);
    }
    return (int64_t)rc;
#endif
}

"#,
                    );
                }
                "aware_rt_arg_count" => {
                    self.out.push_str(
                        r#"static inline int64_t aware_rt_arg_count(void) {
    return (int64_t)aware_g_argc;
}

"#,
                    );
                }
                "aware_rt_arg_get" => {
                    self.out.push_str(
                        r#"static inline AwareString aware_rt_arg_get(int64_t index) {
    if (index < 0 || index >= (int64_t)aware_g_argc || aware_g_argv == NULL) {
        static char err_buf[160];
        snprintf(
            err_buf,
            sizeof(err_buf),
            "cli_argv index out of bounds (index=%" PRId64 ", argc=%d)",
            index,
            aware_g_argc
        );
        aware_fail(aware_str(err_buf));
    }
    return aware_str(aware_g_argv[(size_t)index]);
}

"#,
                    );
                }
                _ => {
                    let ret = self.c_type(&ext.return_type);
                    let params = self.format_c_params(&ext.params);
                    let _ = writeln!(self.out, "extern {ret} {}({params});", ext.name);
                }
            }
        }
        self.out.push('\n');
    }

    fn emit_runtime_init(&mut self) {
        self.out.push_str("static void aware_runtime_init(void) {\n");
        self.out.push_str("#ifdef _WIN32\n");
        self.out.push_str("    SetConsoleOutputCP(CP_UTF8);\n");
        self.out.push_str("#endif\n");
        let leases = self.lease_components.clone();
        for lease in leases {
            let _ = writeln!(self.out, "    aware_lease_init_{}();", lease.name);
        }
        self.out.push_str("}\n\n");
    }

    fn emit_parallel_runtime(&mut self) {
        self.out.push_str(
            r#"/* === Stage 4.4b: Persistent pthread Worker Pool (`parallel_for`) === */
#define AWARE_USES_PTHREAD 1
#ifndef AWARE_PARALLEL_CUTOFF
#define AWARE_PARALLEL_CUTOFF 256LL
#endif
#ifndef AWARE_PARALLEL_MAX_WORKERS
#define AWARE_PARALLEL_MAX_WORKERS 64
#endif

typedef void (*AwareParTaskFn)(int64_t start, int64_t end, void *ctx);

#ifndef _WIN32
typedef struct {
    pthread_mutex_t mu;
    pthread_cond_t cv_work;
    pthread_cond_t cv_done;
    pthread_t threads[AWARE_PARALLEL_MAX_WORKERS];
    int worker_ids[AWARE_PARALLEL_MAX_WORKERS];
    int num_workers;
    int initialized;
    int shutdown;
    uint64_t epoch;
    int active_workers;
    AwareParTaskFn cur_fn;
    void *cur_ctx;
    int64_t cur_base;
    int64_t cur_total;
    int cur_chunks;
} AwareThreadPool;

static AwareThreadPool aware_pool;
static pthread_once_t aware_pool_once = PTHREAD_ONCE_INIT;

static void aware_pool_shutdown(void) {
    if (!aware_pool.initialized) {
        return;
    }
    pthread_mutex_lock(&aware_pool.mu);
    aware_pool.shutdown = 1;
    aware_pool.epoch += 1u;
    pthread_cond_broadcast(&aware_pool.cv_work);
    pthread_mutex_unlock(&aware_pool.mu);

    for (int i = 0; i < aware_pool.num_workers; ++i) {
        pthread_join(aware_pool.threads[i], NULL);
    }
    pthread_cond_destroy(&aware_pool.cv_work);
    pthread_cond_destroy(&aware_pool.cv_done);
    pthread_mutex_destroy(&aware_pool.mu);
    aware_pool.initialized = 0;
}

static void *aware_pool_worker_main(void *arg) {
    int worker_idx = *(const int *)arg;
    uint64_t last_epoch = 0u;

    for (;;) {
        pthread_mutex_lock(&aware_pool.mu);
        while (aware_pool.epoch == last_epoch && !aware_pool.shutdown) {
            pthread_cond_wait(&aware_pool.cv_work, &aware_pool.mu);
        }
        if (aware_pool.shutdown) {
            pthread_mutex_unlock(&aware_pool.mu);
            return NULL;
        }
        last_epoch = aware_pool.epoch;
        AwareParTaskFn fn = aware_pool.cur_fn;
        void *ctx = aware_pool.cur_ctx;
        int64_t base = aware_pool.cur_base;
        int64_t total = aware_pool.cur_total;
        int chunks = aware_pool.cur_chunks;
        pthread_mutex_unlock(&aware_pool.mu);

        if (worker_idx < chunks) {
            int64_t q = total / (int64_t)chunks;
            int64_t rem = total % (int64_t)chunks;
            int64_t chunk_start =
                base + (int64_t)worker_idx * q + ((worker_idx < rem) ? (int64_t)worker_idx : rem);
            int64_t chunk_end = chunk_start + q + ((worker_idx < rem) ? 1LL : 0LL);
            if (chunk_start < chunk_end) {
                fn(chunk_start, chunk_end, ctx);
            }
        }

        pthread_mutex_lock(&aware_pool.mu);
        aware_pool.active_workers -= 1;
        if (aware_pool.active_workers == 0) {
            pthread_cond_signal(&aware_pool.cv_done);
        }
        pthread_mutex_unlock(&aware_pool.mu);
    }
}

static void aware_pool_init_impl(void) {
    memset(&aware_pool, 0, sizeof(aware_pool));
    long ncpu = sysconf(_SC_NPROCESSORS_ONLN);
    int total_threads = (ncpu > 1L) ? (int)ncpu : 1;
    if (total_threads > AWARE_PARALLEL_MAX_WORKERS + 1) {
        total_threads = AWARE_PARALLEL_MAX_WORKERS + 1;
    }
    int workers = total_threads - 1;
    if (workers <= 0) {
        return;
    }
    if (pthread_mutex_init(&aware_pool.mu, NULL) != 0) {
        return;
    }
    if (pthread_cond_init(&aware_pool.cv_work, NULL) != 0) {
        pthread_mutex_destroy(&aware_pool.mu);
        return;
    }
    if (pthread_cond_init(&aware_pool.cv_done, NULL) != 0) {
        pthread_cond_destroy(&aware_pool.cv_work);
        pthread_mutex_destroy(&aware_pool.mu);
        return;
    }

    int spawned = 0;
    for (int i = 0; i < workers; ++i) {
        aware_pool.worker_ids[spawned] = spawned + 1;
        if (pthread_create(
                &aware_pool.threads[spawned],
                NULL,
                aware_pool_worker_main,
                &aware_pool.worker_ids[spawned]
            ) == 0) {
            spawned += 1;
        }
    }
    if (spawned == 0) {
        pthread_cond_destroy(&aware_pool.cv_done);
        pthread_cond_destroy(&aware_pool.cv_work);
        pthread_mutex_destroy(&aware_pool.mu);
        return;
    }
    aware_pool.num_workers = spawned;
    aware_pool.initialized = 1;
    atexit(aware_pool_shutdown);
}

static inline void aware_parallel_for(
    int64_t start,
    int64_t end,
    AwareParTaskFn fn,
    void *ctx
) {
    if (end <= start) {
        return;
    }
    int64_t total = end - start;
    if (total < AWARE_PARALLEL_CUTOFF) {
        fn(start, end, ctx);
        return;
    }
    pthread_once(&aware_pool_once, aware_pool_init_impl);
    if (!aware_pool.initialized || aware_pool.num_workers <= 0) {
        fn(start, end, ctx);
        return;
    }

    int chunks = aware_pool.num_workers + 1;
    if ((int64_t)chunks > total) {
        chunks = (int)total;
    }

    pthread_mutex_lock(&aware_pool.mu);
    aware_pool.cur_fn = fn;
    aware_pool.cur_ctx = ctx;
    aware_pool.cur_base = start;
    aware_pool.cur_total = total;
    aware_pool.cur_chunks = chunks;
    aware_pool.active_workers = aware_pool.num_workers;
    aware_pool.epoch += 1u;
    pthread_cond_broadcast(&aware_pool.cv_work);
    pthread_mutex_unlock(&aware_pool.mu);

    int64_t q = total / (int64_t)chunks;
    int64_t rem = total % (int64_t)chunks;
    int64_t main_start = start;
    int64_t main_end = start + q + ((rem > 0LL) ? 1LL : 0LL);
    if (main_start < main_end) {
        fn(main_start, main_end, ctx);
    }

    pthread_mutex_lock(&aware_pool.mu);
    while (aware_pool.active_workers > 0) {
        pthread_cond_wait(&aware_pool.cv_done, &aware_pool.mu);
    }
    pthread_mutex_unlock(&aware_pool.mu);
}
#else
static inline void aware_parallel_for(
    int64_t start,
    int64_t end,
    AwareParTaskFn fn,
    void *ctx
) {
    if (end <= start) {
        return;
    }
    fn(start, end, ctx);
}
#endif

"#,
        );
    }

    fn emit_prop_runtime(&mut self) {
        let has_cli_seed = if self.prop_seed.is_some() { 1 } else { 0 };
        let cli_seed = self.prop_seed.unwrap_or(0);
        let _ = writeln!(
            self.out,
            r#"/* === Stage 4.6: Deterministic Property-Based Testing Runtime (splitmix64 + Shrinker) === */
#define AWARE_PROP_HAS_CLI_SEED {has_cli_seed}
#define AWARE_PROP_CLI_SEED UINT64_C({cli_seed})

static uint64_t aware_prop_resolve_seed(bool has_src_seed, uint64_t src_seed) {{
    const char *env_seed = getenv("AWARE_PROP_SEED");
    if (env_seed != NULL && env_seed[0] != '\0') {{
        char *endp = NULL;
        unsigned long long parsed = strtoull(env_seed, &endp, 10);
        if (endp != NULL && *endp == '\0') {{
            return (uint64_t)parsed;
        }}
    }}
    if (AWARE_PROP_HAS_CLI_SEED) {{
        return (uint64_t)AWARE_PROP_CLI_SEED;
    }}
    if (has_src_seed) {{
        return src_seed;
    }}
    return UINT64_C(123456789);
}}

static inline uint64_t aware_prop_splitmix64(uint64_t *state) {{
    uint64_t z = (*state += UINT64_C(0x9E3779B97F4A7C15));
    z = (z ^ (z >> 30)) * UINT64_C(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)) * UINT64_C(0x94D049BB133111EB);
    return z ^ (z >> 31);
}}

static inline int64_t aware_prop_gen_int(uint64_t *rng, int64_t iter) {{
    uint64_t r = aware_prop_splitmix64(rng);
    uint64_t tier = (r & 3u);
    uint64_t mag_bits = (r >> 2);
    int64_t bound = 16;
    if (tier == 1u) {{
        bound = (iter < 10) ? 32 : 256;
    }} else if (tier == 2u) {{
        bound = (iter < 10) ? 128 : 4096;
    }} else if (tier == 3u) {{
        bound = (iter < 10) ? 512 : 1000000;
    }}
    uint64_t span = (uint64_t)(bound * 2 + 1);
    return (int64_t)(mag_bits % span) - bound;
}}

static inline double aware_prop_gen_float(uint64_t *rng, int64_t iter) {{
    uint64_t r = aware_prop_splitmix64(rng);
    uint64_t tier = (r & 3u);
    double scale = 10.0;
    if (tier == 1u) {{
        scale = (iter < 10) ? 25.0 : 100.0;
    }} else if (tier == 2u) {{
        scale = (iter < 10) ? 100.0 : 1000.0;
    }} else if (tier == 3u) {{
        scale = (iter < 10) ? 500.0 : 100000.0;
    }}
    double unit = ((double)(r >> 11) * (1.0 / 9007199254740992.0)) * 2.0 - 1.0;
    double v = unit * scale;
    return (v == 0.0) ? 0.0 : v;
}}

static inline bool aware_prop_gen_bool(uint64_t *rng) {{
    return (aware_prop_splitmix64(rng) & 1u) != 0u;
}}

#define AWARE_PROP_MAX_STR_LEN 64u

static inline AwareString aware_prop_gen_str(uint64_t *rng, int64_t iter, char *buf, size_t max_len) {{
    uint64_t r = aware_prop_splitmix64(rng);
    uint64_t tier = (r & 3u);
    size_t bound = 4u;
    if (tier == 1u) {{
        bound = (iter < 10) ? 8u : 16u;
    }} else if (tier == 2u) {{
        bound = (iter < 10) ? 16u : 32u;
    }} else if (tier == 3u) {{
        bound = (iter < 10) ? 24u : max_len;
    }}
    if (bound > max_len) {{
        bound = max_len;
    }}
    size_t len = (size_t)((r >> 2) % (uint64_t)(bound + 1u));
    for (size_t i = 0u; i < len; ++i) {{
        uint64_t cr = aware_prop_splitmix64(rng);
        buf[i] = (char)(32u + (cr % 95u));
    }}
    buf[len] = '\0';
    AwareString out = {{ .ptr = buf, .len = len }};
    return out;
}}

static inline int aware_prop_char_rank(unsigned char c) {{
    if (c == (unsigned char)'a') {{ return 0; }}
    if (c == (unsigned char)'0') {{ return 1; }}
    if (c == (unsigned char)' ') {{ return 2; }}
    if (c > (unsigned char)'a' && c <= (unsigned char)'z') {{ return 3 + (int)(c - (unsigned char)'a'); }}
    if (c > (unsigned char)'0' && c <= (unsigned char)'9') {{ return 30 + (int)(c - (unsigned char)'0'); }}
    if (c >= (unsigned char)'A' && c <= (unsigned char)'Z') {{ return 40 + (int)(c - (unsigned char)'A'); }}
    return 100 + (int)c;
}}

static inline void aware_prop_fprint_escaped_str(FILE *fp, AwareString s) {{
    fputc('"', fp);
    for (size_t i = 0u; i < s.len; ++i) {{
        unsigned char c = (unsigned char)s.ptr[i];
        if (c == (unsigned char)'"') {{
            fputs("\\\"", fp);
        }} else if (c == (unsigned char)'\\') {{
            fputs("\\\\", fp);
        }} else if (c == (unsigned char)'\n') {{
            fputs("\\n", fp);
        }} else if (c == (unsigned char)'\r') {{
            fputs("\\r", fp);
        }} else if (c == (unsigned char)'\t') {{
            fputs("\\t", fp);
        }} else if (c >= 0x20u && c <= 0x7Eu) {{
            fputc((int)c, fp);
        }} else {{
            fprintf(fp, "\\x%02x", (unsigned)c);
        }}
    }}
    fputc('"', fp);
}}
"#
        );
    }

    fn emit_fn_prototypes(&mut self) {
        self.out
            .push_str("/* === Aware Function Prototypes === */\n");
        let bridge_fns = self.bridge_fns.clone();
        for f in bridge_fns {
            let ret = self.c_type(&f.return_type);
            let params = self.format_c_params(&f.params);
            let _ = writeln!(self.out, "static inline {ret} aware_fn_{}({params});", f.name);
        }
        let core_fns = self.core_fns.clone();
        for f in core_fns {
            let ret = self.c_type(&f.return_type);
            let params = self.format_c_params(&f.params);
            let _ = writeln!(self.out, "static {ret} aware_fn_{}({params});", f.name);
        }
        self.out.push('\n');
    }

    fn emit_mock_dispatch_slots(&mut self) {
        if self.mocked_bridge_fns.is_empty() {
            return;
        }
        self.out
            .push_str("/* === Swappable Test Bridge Dispatch Slots === */\n");
        let bridge_fns = self.bridge_fns.clone();
        for f in bridge_fns {
            if !self.mocked_bridge_fns.contains(&f.name) {
                continue;
            }
            let ret = self.c_type(&f.return_type);
            let params = self.format_c_params(&f.params);
            let _ = writeln!(
                self.out,
                "typedef {ret} (*AwareMockFn_{})({params});",
                f.name
            );
            let _ = writeln!(
                self.out,
                "static AwareMockFn_{} aware_mock_{} = NULL;",
                f.name, f.name
            );
        }
        self.out.push('\n');
    }

    fn current_source_file_c(&self) -> String {
        if self.current_source_file == self.source_file {
            "AWARE_SOURCE_FILE".to_string()
        } else {
            format!(
                "\"{}\"",
                escape_c_string(&self.current_source_file.replace('\\', "/"))
            )
        }
    }

    fn emit_line_directive(&mut self, line: usize) {
        if line == 0 {
            return;
        }
        let norm_file = self.current_source_file.replace('\\', "/");
        if self
            .last_line_directive
            .as_ref()
            .is_some_and(|(f, l)| *l == line && f == &norm_file)
        {
            return;
        }
        if !self.out.is_empty() && !self.out.ends_with('\n') {
            self.out.push('\n');
        }
        let escaped = escape_c_string(&norm_file);
        let _ = writeln!(self.out, "#line {line} \"{escaped}\"");
        self.last_line_directive = Some((norm_file, line));
    }

    fn emit_fn_def(&mut self, f: &FnDecl, is_bridge: bool) -> Result<(), CodegenError> {
        self.current_source_file = self
            .fn_source_files
            .get(&f.name)
            .cloned()
            .unwrap_or_else(|| self.source_file.clone());
        self.last_line_directive = None;
        self.emit_line_directive(f.span.line);

        let ret = self.c_type(&f.return_type);
        let params = self.format_c_params(&f.params);
        let qual = if is_bridge { "static inline" } else { "static" };
        let _ = writeln!(self.out, "{qual} {ret} aware_fn_{}({params}) {{", f.name);

        self.var_scopes.clear();
        self.ref_params.clear();
        self.slice_params.clear();
        self.current_fn_return_type = self.resolve_type(&f.return_type);
        self.active_try_frames.clear();
        self.loop_try_depth_stack.clear();
        self.active_brief_frames.clear();
        self.loop_brief_depth_stack.clear();
        self.active_loan_frames.clear();
        self.loop_loan_depth_stack.clear();
        self.active_mock_frames.clear();
        self.loop_mock_depth_stack.clear();
        let mut root = HashMap::new();
        for p in &f.params {
            let resolved_pty = self.resolve_type(&p.ty);
            root.insert(p.name.clone(), resolved_pty.clone());
            if p.name.starts_with("__") {
                let _ = writeln!(self.out, "    (void)aware_v_{};", p.name);
            }
            if p.mode != ParamMode::Value {
                if matches!(&resolved_pty, Type::Slice(_)) {
                    self.slice_params.insert(p.name.clone(), p.mode);
                } else {
                    self.ref_params.insert(p.name.clone(), p.mode);
                }
            }
        }
        self.var_scopes.push(root);

        self.indent = 1;
        if is_bridge && self.mocked_bridge_fns.contains(&f.name) {
            let call_args = f
                .params
                .iter()
                .map(|p| format!("aware_v_{}", p.name))
                .collect::<Vec<_>>()
                .join(", ");
            self.write_indent();
            let _ = writeln!(self.out, "if (aware_mock_{} != NULL) {{", f.name);
            self.indent += 1;
            self.write_indent();
            if self.resolve_type(&f.return_type) == Type::Void {
                let _ = writeln!(self.out, "aware_mock_{}({call_args});", f.name);
                self.write_indent();
                self.out.push_str("return;\n");
            } else {
                let _ = writeln!(self.out, "return aware_mock_{}({call_args});", f.name);
            }
            self.indent -= 1;
            self.write_indent();
            self.out.push_str("}\n");
        }
        for stmt in &f.body.stmts {
            self.emit_stmt(stmt)?;
        }
        self.indent = 0;

        self.var_scopes.clear();
        self.ref_params.clear();
        self.slice_params.clear();
        self.out.push_str("}\n\n");
        Ok(())
    }

    fn emit_c_main(&mut self) -> Result<(), CodegenError> {
        let Some(main_fn) = self.core_fns.iter().find(|f| f.name == "main").copied() else {
            return Ok(());
        };
        if !main_fn.params.is_empty() {
            return Err(CodegenError {
                message: format!(
                    "entry point 'main' takes {} parameter(s), but standalone Linux executables require 'fn main()' with 0 parameters",
                    main_fn.params.len()
                ),
            });
        }

        self.current_source_file = self
            .fn_source_files
            .get("main")
            .cloned()
            .unwrap_or_else(|| self.source_file.clone());
        self.last_line_directive = None;
        self.emit_line_directive(main_fn.span.line);
        self.out.push_str("int main(int argc, char **argv) {\n");
        self.out.push_str("    aware_g_argc = argc;\n");
        self.out.push_str("    aware_g_argv = argv;\n");
        self.out.push_str("    aware_runtime_init();\n");
        match main_fn.return_type {
            Type::Int => {
                self.out.push_str("    int64_t rc = aware_fn_main();\n");
                self.out.push_str("    return (int)rc;\n");
            }
            Type::Void => {
                self.out.push_str("    aware_fn_main();\n");
                self.out.push_str("    return 0;\n");
            }
            _ => {
                self.out.push_str("    (void)aware_fn_main();\n");
                self.out.push_str("    return 0;\n");
            }
        }
        self.out.push_str("}\n");
        Ok(())
    }

    // ------------------------------------------------------------------------
    // Statements
    // ------------------------------------------------------------------------

    fn emit_block(&mut self, block: &Block) -> Result<(), CodegenError> {
        self.var_scopes.push(HashMap::new());
        for stmt in &block.stmts {
            self.emit_stmt(stmt)?;
        }
        self.var_scopes.pop();
        Ok(())
    }

    fn emit_stmt(&mut self, stmt: &Stmt) -> Result<(), CodegenError> {
        self.emit_line_directive(stmt_span(stmt).line);
        match stmt {
            Stmt::Let {
                name,
                ty,
                value,
                span,
                ..
            } => {
                let resolved_ty = ty
                    .as_ref()
                    .map(|t| self.resolve_type(t))
                    .or_else(|| self.infer_expr_type(value))
                    .ok_or_else(|| CodegenError {
                        message: format!("could not infer C type for local variable '{name}'"),
                    })?;
                let c_ty = self.c_type(&resolved_ty);
                let val_code = if let Expr::ListNew { .. } = value {
                    if let Type::List(inner) = &resolved_ty {
                        format!(
                            "aware_list_{}_new()",
                            c_type_suffix(inner, &self.const_int_values)
                        )
                    } else {
                        return Err(CodegenError {
                            message: format!(
                                "cannot initialize non-list variable '{name}' with 'List.new()'"
                            ),
                        });
                    }
                } else {
                    self.emit_expr_as_type(value, &resolved_ty, name, span.line)?
                };
                self.write_indent();
                let _ = writeln!(self.out, "{c_ty} aware_v_{name} = {val_code};");
                if name.starts_with("__") {
                    self.write_indent();
                    let _ = writeln!(self.out, "(void)aware_v_{name};");
                }
                if let Some(top) = self.var_scopes.last_mut() {
                    top.insert(name.clone(), resolved_ty);
                }
            }
            Stmt::Assign {
                target,
                op,
                value,
                span,
            } => {
                let lhs = self.emit_expr(target)?;
                if *op == AssignOp::Assign {
                    if let Some(target_ty) = self.infer_expr_type(target) {
                        if let Type::FixedStr(cap_len) = &target_ty {
                            let cap = self.resolve_array_len(cap_len);
                            let val_ty = self.infer_expr_type(value);
                            if matches!(&val_ty, Some(Type::FixedStr(src_len)) if self.resolve_array_len(src_len) == cap)
                            {
                                let rhs = self.emit_expr(value)?;
                                self.write_indent();
                                let _ = writeln!(self.out, "{lhs} = {rhs};");
                            } else {
                                let src_view = self.emit_expr_as_aware_string(value)?;
                                let desc = expr_target_label(target);
                                let src_file_c = self.current_source_file_c();
                                self.write_indent();
                                let _ = writeln!(
                                    self.out,
                                    "aware_fstr_copy_checked(({lhs}).data, &({lhs}).len, {cap}u, {src_view}, \"{}\", {src_file_c}, {});",
                                    escape_c_string(&desc),
                                    span.line
                                );
                            }
                            return Ok(());
                        }
                        if matches!(&target_ty, Type::Array(_, _) | Type::String) {
                            let desc = expr_target_label(target);
                            let rhs =
                                self.emit_expr_as_type(value, &target_ty, &desc, span.line)?;
                            self.write_indent();
                            let _ = writeln!(self.out, "{lhs} = {rhs};");
                            return Ok(());
                        }
                    }
                }
                let rhs = self.emit_expr(value)?;
                let clamp_ty = self
                    .target_component_name(target)
                    .filter(|c| self.in_clamp_for(c))
                    .and_then(|_| self.infer_expr_type(target))
                    .filter(|t| matches!(t, Type::Int | Type::Float));

                if let Some(ty) = clamp_ty {
                    let clamp_fn = if ty == Type::Float {
                        "aware_clamp_f64"
                    } else {
                        "aware_clamp_i64"
                    };
                    let c_ty = self.c_type(&ty);
                    match op {
                        AssignOp::Assign => {
                            self.write_indent();
                            let _ = writeln!(self.out, "{lhs} = {clamp_fn}({rhs});");
                        }
                        AssignOp::AddAssign
                        | AssignOp::SubAssign
                        | AssignOp::MulAssign
                        | AssignOp::DivAssign => {
                            let bin_sym = match op {
                                AssignOp::AddAssign => "+",
                                AssignOp::SubAssign => "-",
                                AssignOp::MulAssign => "*",
                                AssignOp::DivAssign => "/",
                                AssignOp::Assign => unreachable!(),
                            };
                            self.write_indent();
                            let _ = writeln!(self.out, "{{");
                            self.indent += 1;
                            self.write_indent();
                            let _ = writeln!(self.out, "{c_ty} *aware_clamp_p = &({lhs});");
                            self.write_indent();
                            let _ = writeln!(
                                self.out,
                                "*aware_clamp_p = {clamp_fn}((*aware_clamp_p) {bin_sym} ({rhs}));"
                            );
                            self.indent -= 1;
                            self.write_indent();
                            self.out.push_str("}\n");
                        }
                    }
                } else {
                    let op_str = match op {
                        AssignOp::Assign => "=",
                        AssignOp::AddAssign => "+=",
                        AssignOp::SubAssign => "-=",
                        AssignOp::MulAssign => "*=",
                        AssignOp::DivAssign => "/=",
                    };
                    self.write_indent();
                    let _ = writeln!(self.out, "{lhs} {op_str} {rhs};");
                }
            }
            Stmt::IfAlive {
                target,
                then_branch,
                else_branch,
                ..
            } => {
                let handle_expr = self.emit_expr(target)?;
                self.write_indent();
                let _ = writeln!(self.out, "if (aware_alive({handle_expr})) {{");
                self.indent += 1;
                self.emit_block(then_branch)?;
                self.indent -= 1;
                self.write_indent();
                self.out.push_str("} else {\n");
                self.indent += 1;
                self.emit_block(else_branch)?;
                self.indent -= 1;
                self.write_indent();
                self.out.push_str("}\n");
            }
            Stmt::If {
                condition,
                then_branch,
                else_branch,
                ..
            } => {
                let cond_code = self.emit_expr(condition)?;
                self.write_indent();
                let _ = writeln!(self.out, "if ({cond_code}) {{");
                self.indent += 1;
                self.emit_block(then_branch)?;
                self.indent -= 1;
                if let Some(eb) = else_branch {
                    self.write_indent();
                    self.out.push_str("} else {\n");
                    self.indent += 1;
                    match eb {
                        ElseBranch::Block(b) => self.emit_block(b)?,
                        ElseBranch::If(nested) => self.emit_stmt(nested)?,
                    }
                    self.indent -= 1;
                }
                self.write_indent();
                self.out.push_str("}\n");
            }
            Stmt::While {
                condition, body, ..
            } => {
                let cond_code = self.emit_expr(condition)?;
                self.write_indent();
                let _ = writeln!(self.out, "while ({cond_code}) {{");
                self.indent += 1;
                self.loop_try_depth_stack.push(self.active_try_frames.len());
                self.loop_brief_depth_stack
                    .push(self.active_brief_frames.len());
                self.loop_loan_depth_stack
                    .push(self.active_loan_frames.len());
                self.loop_mock_depth_stack
                    .push(self.active_mock_frames.len());
                self.emit_block(body)?;
                self.loop_mock_depth_stack.pop();
                self.loop_loan_depth_stack.pop();
                self.loop_brief_depth_stack.pop();
                self.loop_try_depth_stack.pop();
                self.indent -= 1;
                self.write_indent();
                self.out.push_str("}\n");
            }
            Stmt::ForRange {
                var,
                start,
                end,
                body,
                ..
            } => {
                let start_code = self.emit_expr(start)?;
                let end_code = self.emit_expr(end)?;
                let for_id = self.for_counter;
                self.for_counter += 1;
                let end_var = format!("aware_for_end_{for_id}");
                let is_wildcard = var == "_";
                let c_loop_var = if is_wildcard {
                    format!("aware_for_ign_{for_id}")
                } else {
                    format!("aware_v_{var}")
                };

                self.write_indent();
                let _ = writeln!(
                    self.out,
                    "for (int64_t {c_loop_var} = ({start_code}), {end_var} = ({end_code}); {c_loop_var} < {end_var}; ++{c_loop_var}) {{"
                );
                self.indent += 1;
                self.loop_try_depth_stack.push(self.active_try_frames.len());
                self.loop_brief_depth_stack
                    .push(self.active_brief_frames.len());
                self.loop_loan_depth_stack
                    .push(self.active_loan_frames.len());
                self.loop_mock_depth_stack
                    .push(self.active_mock_frames.len());
                self.var_scopes.push(HashMap::new());
                if !is_wildcard {
                    if let Some(top) = self.var_scopes.last_mut() {
                        top.insert(var.clone(), Type::Int);
                    }
                }
                for s in &body.stmts {
                    self.emit_stmt(s)?;
                }
                self.var_scopes.pop();
                self.loop_mock_depth_stack.pop();
                self.loop_loan_depth_stack.pop();
                self.loop_brief_depth_stack.pop();
                self.loop_try_depth_stack.pop();
                self.indent -= 1;
                self.write_indent();
                self.out.push_str("}\n");
            }
            Stmt::ParallelFor {
                var,
                start,
                end,
                body,
                ..
            } => {
                self.emit_parallel_for_stmt(var, start, end, body)?;
            }
            Stmt::Break { .. } => {
                self.emit_loop_mock_unwind();
                self.emit_loop_loan_unwind();
                self.emit_loop_brief_unwind();
                self.emit_loop_try_unwind();
                self.write_indent();
                self.out.push_str("break;\n");
            }
            Stmt::Continue { .. } => {
                self.emit_loop_mock_unwind();
                self.emit_loop_loan_unwind();
                self.emit_loop_brief_unwind();
                self.emit_loop_try_unwind();
                self.write_indent();
                self.out.push_str("continue;\n");
            }
            Stmt::Match {
                scrutinee, arms, ..
            } => {
                let scrut_code = self.emit_expr(scrutinee)?;
                let scrut_ty = self.infer_expr_type(scrutinee).ok_or_else(|| CodegenError {
                    message: "cannot infer enum type for 'match' scrutinee in Stage 4".to_string(),
                })?;
                let c_ty = self.c_type(&scrut_ty);
                let match_id = self.match_counter;
                self.match_counter += 1;
                let match_var = format!("aware_match_{match_id}");

                self.write_indent();
                let _ = writeln!(self.out, "{{");
                self.indent += 1;
                self.write_indent();
                let _ = writeln!(self.out, "{c_ty} {match_var} = {scrut_code};");
                self.write_indent();
                let _ = writeln!(self.out, "switch ({match_var}.tag) {{");
                self.indent += 1;

                for arm in arms {
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "case AWARE_TAG_{}_{}: {{",
                        arm.enum_name, arm.variant_name
                    );
                    self.indent += 1;
                    self.var_scopes.push(HashMap::new());
                    if let Some(binding) = &arm.binding {
                        if let Some(Some(payload_ty)) = self
                            .enum_variants
                            .get(&(arm.enum_name.clone(), arm.variant_name.clone()))
                            .cloned()
                        {
                            let p_c_ty = self.c_type(&payload_ty);
                            self.write_indent();
                            let _ = writeln!(
                                self.out,
                                "{p_c_ty} aware_v_{binding} = {match_var}.payload.v_{};",
                                arm.variant_name
                            );
                            if let Some(top) = self.var_scopes.last_mut() {
                                top.insert(binding.clone(), payload_ty);
                            }
                        }
                    }
                    for s in &arm.body.stmts {
                        self.emit_stmt(s)?;
                    }
                    self.var_scopes.pop();
                    self.write_indent();
                    self.out.push_str("break;\n");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                }

                self.write_indent();
                self.out.push_str("default:\n");
                self.indent += 1;
                self.write_indent();
                self.out.push_str("aware_unreachable();\n");
                self.indent -= 1;

                self.indent -= 1;
                self.write_indent();
                self.out.push_str("}\n");
                self.indent -= 1;
                self.write_indent();
                self.out.push_str("}\n");
            }
            Stmt::TryCatch {
                policy,
                components,
                try_block,
                catch_binding,
                catch_block,
                span,
            } => {
                let comps_display = components.join(", ");

                // Fast zero-overhead path: pure `try clamp (...)` without `catch` or `fail`
                // needs no `setjmp` frame (eliminating loop overhead and `-Wclobbered`).
                if *policy == TryPolicy::Clamp
                    && catch_block.is_none()
                    && !block_has_fail_stmt(try_block)
                {
                    self.write_indent();
                    let _ = writeln!(self.out, "{{ /* try clamp ({comps_display}) */");
                    self.indent += 1;
                    self.active_try_frames.push(ActiveTryFrame {
                        frame_var: String::new(),
                        policy: *policy,
                        components: components.iter().cloned().collect(),
                        snap_vars: Vec::new(),
                    });
                    self.emit_block(try_block)?;
                    self.active_try_frames.pop();
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    return Ok(());
                }

                let frame_id = self.try_counter;
                self.try_counter += 1;
                let frame_var = format!("aware_try_frame_{frame_id}");

                self.write_indent();
                let _ = writeln!(self.out, "{{ /* try {policy} ({comps_display}) */");
                self.indent += 1;

                // For `rollback`, snapshot every listed component's global SoA/Lease storage.
                let mut snaps: Vec<(String, String)> = Vec::new();
                if *policy == TryPolicy::Rollback {
                    for (idx, comp) in components.iter().enumerate() {
                        let snap_var = format!("aware_snap_{frame_id}_{idx}");
                        if self.soa_names.contains(comp) {
                            let global_var = format!("aware_soa_{comp}");
                            self.write_indent();
                            let _ = writeln!(
                                self.out,
                                "AwareSoA_{comp} *{snap_var} = (AwareSoA_{comp} *)malloc(sizeof({global_var}));"
                            );
                            self.write_indent();
                            let _ = writeln!(
                                self.out,
                                "if ({snap_var} != NULL) {{ memcpy({snap_var}, &{global_var}, sizeof({global_var})); }}"
                            );
                            snaps.push((snap_var, global_var));
                        } else if self.lease_names.contains(comp) {
                            let global_var = format!("aware_lease_{comp}");
                            self.write_indent();
                            let _ = writeln!(
                                self.out,
                                "AwareLeasePool_{comp} *{snap_var} = (AwareLeasePool_{comp} *)malloc(sizeof({global_var}));"
                            );
                            self.write_indent();
                            let _ = writeln!(
                                self.out,
                                "if ({snap_var} != NULL) {{ memcpy({snap_var}, &{global_var}, sizeof({global_var})); }}"
                            );
                            snaps.push((snap_var, global_var));
                        }
                    }
                }

                let mut try_mock_bridges: BTreeSet<String> = BTreeSet::new();
                collect_mocked_bridges_in_block(try_block, &mut try_mock_bridges);
                for b in &try_mock_bridges {
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "AwareMockFn_{b} aware_try_mock_{frame_id}_{b} = aware_mock_{b};"
                    );
                }

                self.write_indent();
                let _ = writeln!(self.out, "AwareTryFrame {frame_var};");
                self.write_indent();
                let _ = writeln!(self.out, "{frame_var}.error_msg = aware_str(\"\");");
                self.write_indent();
                let _ = writeln!(self.out, "{frame_var}.brief_offset = aware_brief_offset;");
                self.write_indent();
                let _ = writeln!(self.out, "{frame_var}.brief_depth = aware_brief_depth;");
                self.write_indent();
                let _ = writeln!(self.out, "{frame_var}.loan_top = aware_loan_top;");
                self.write_indent();
                let _ = writeln!(self.out, "{frame_var}.prev = aware_try_top;");
                self.write_indent();
                let _ = writeln!(self.out, "aware_try_top = &{frame_var};");
                self.write_indent();
                let _ = writeln!(self.out, "if (setjmp({frame_var}.env) == 0) {{");

                self.indent += 1;
                self.active_try_frames.push(ActiveTryFrame {
                    frame_var: frame_var.clone(),
                    policy: *policy,
                    components: components.iter().cloned().collect(),
                    snap_vars: snaps.iter().map(|(s, _)| s.clone()).collect(),
                });
                self.emit_block(try_block)?;
                self.active_try_frames.pop();
                self.write_indent();
                let _ = writeln!(self.out, "aware_try_top = {frame_var}.prev;");
                for (snap_var, _) in &snaps {
                    self.write_indent();
                    let _ = writeln!(self.out, "free({snap_var});");
                }
                self.indent -= 1;

                self.write_indent();
                self.out.push_str("} else {\n");
                self.indent += 1;
                self.write_indent();
                let _ = writeln!(self.out, "aware_try_top = {frame_var}.prev;");
                self.write_indent();
                let _ = writeln!(self.out, "aware_brief_offset = {frame_var}.brief_offset;");
                self.write_indent();
                let _ = writeln!(self.out, "aware_brief_depth = {frame_var}.brief_depth;");
                self.write_indent();
                let _ = writeln!(self.out, "aware_loan_unwind_to({frame_var}.loan_top);");
                for b in &try_mock_bridges {
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "aware_mock_{b} = aware_try_mock_{frame_id}_{b};"
                    );
                }

                if *policy == TryPolicy::Rollback {
                    for (snap_var, global_var) in &snaps {
                        self.write_indent();
                        let _ = writeln!(
                            self.out,
                            "if ({snap_var} != NULL) {{ memcpy(&{global_var}, {snap_var}, sizeof({global_var})); free({snap_var}); }}"
                        );
                    }
                }

                if let Some(cb) = catch_block {
                    self.var_scopes.push(HashMap::new());
                    if let Some(binding) = catch_binding {
                        self.write_indent();
                        let _ = writeln!(
                            self.out,
                            "AwareString aware_v_{binding} = {frame_var}.error_msg;"
                        );
                        if let Some(top) = self.var_scopes.last_mut() {
                            top.insert(binding.clone(), Type::String);
                        }
                    }
                    for s in &cb.stmts {
                        self.emit_stmt(s)?;
                    }
                    self.var_scopes.pop();
                }

                if *policy == TryPolicy::Halt {
                    let src_file_c = self.current_source_file_c();
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "fprintf(stderr, \"aware halt ({comps_display}): %.*s (at %s:%d)\\n\", (int){frame_var}.error_msg.len, {frame_var}.error_msg.ptr, {src_file_c}, {});",
                        span.line
                    );
                    self.write_indent();
                    self.out.push_str("fflush(stderr);\n");
                    self.write_indent();
                    self.out.push_str("exit(1);\n");
                }

                self.indent -= 1;
                self.write_indent();
                self.out.push_str("}\n");

                self.indent -= 1;
                self.write_indent();
                self.out.push_str("}\n");
            }
            Stmt::Brief { body, .. } => {
                let brief_id = self.brief_counter;
                self.brief_counter += 1;
                let saved_var = format!("aware_brief_saved_{brief_id}");
                self.write_indent();
                let _ = writeln!(self.out, "{{ /* brief */");
                self.indent += 1;
                self.write_indent();
                let _ = writeln!(self.out, "size_t {saved_var} = aware_brief_offset;");
                self.write_indent();
                self.out.push_str("aware_brief_depth += 1u;\n");
                self.active_brief_frames.push(saved_var.clone());
                self.emit_block(body)?;
                self.active_brief_frames.pop();
                self.write_indent();
                self.out.push_str("aware_brief_depth -= 1u;\n");
                self.write_indent();
                let _ = writeln!(self.out, "aware_brief_offset = {saved_var};");
                self.indent -= 1;
                self.write_indent();
                self.out.push_str("}\n");
            }
            Stmt::Loan { body, .. } => {
                let loan_id = self.loan_counter;
                self.loan_counter += 1;
                let frame_var = format!("aware_loan_frame_{loan_id}");
                self.write_indent();
                let _ = writeln!(self.out, "{{ /* loan */");
                self.indent += 1;
                self.write_indent();
                let _ = writeln!(self.out, "AwareLoanFrame {frame_var};");
                self.write_indent();
                let _ = writeln!(self.out, "aware_loan_push(&{frame_var});");
                self.active_loan_frames.push(frame_var.clone());
                self.emit_block(body)?;
                self.active_loan_frames.pop();
                self.write_indent();
                let _ = writeln!(self.out, "aware_loan_pop(&{frame_var});");
                self.indent -= 1;
                self.write_indent();
                self.out.push_str("}\n");
            }
            Stmt::Mock { bindings, body, .. } => {
                let mock_id = self.mock_counter;
                self.mock_counter += 1;
                let mut frame: Vec<(String, String)> = Vec::with_capacity(bindings.len());
                self.write_indent();
                let _ = writeln!(self.out, "{{ /* mock */");
                self.indent += 1;
                for (idx, b) in bindings.iter().enumerate() {
                    let saved_var = format!("aware_mock_saved_{mock_id}_{idx}");
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "AwareMockFn_{} {saved_var} = aware_mock_{};",
                        b.bridge_fn, b.bridge_fn
                    );
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "aware_mock_{} = aware_fn_{};",
                        b.bridge_fn, b.stub_fn
                    );
                    frame.push((b.bridge_fn.clone(), saved_var));
                }
                self.active_mock_frames.push(frame.clone());
                self.emit_block(body)?;
                self.active_mock_frames.pop();
                for (bridge_fn, saved_var) in frame.iter().rev() {
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_mock_{bridge_fn} = {saved_var};");
                }
                self.indent -= 1;
                self.write_indent();
                self.out.push_str("}\n");
            }
            Stmt::Forall {
                params,
                runs,
                seed,
                body,
                span,
            } => {
                self.emit_forall_stmt(params, *runs, *seed, body, *span)?;
            }
            Stmt::Return { value, span } => {
                // Evaluate return value BEFORE unwinding active mock/try/brief/loan frames & freeing rollback snapshots.
                let outer_setjmp_frame = self
                    .active_try_frames
                    .iter()
                    .find(|f| !f.frame_var.is_empty())
                    .cloned();
                let outer_brief = self.active_brief_frames.first().cloned();
                let brief_count = self.active_brief_frames.len();
                let outer_loan = self.active_loan_frames.first().cloned();
                let active_mocks = self.active_mock_frames.clone();
                let needs_unwind = outer_setjmp_frame.is_some()
                    || outer_brief.is_some()
                    || outer_loan.is_some()
                    || !active_mocks.is_empty();

                let ret_ty_expected = self.current_fn_return_type.clone();
                if needs_unwind {
                    let active_snaps: Vec<String> = self
                        .active_try_frames
                        .iter()
                        .rev()
                        .flat_map(|f| f.snap_vars.iter().cloned())
                        .collect();
                    if let Some(expr) = value {
                        let ret_code = self.emit_expr_as_type(
                            expr,
                            &ret_ty_expected,
                            "return",
                            span.line,
                        )?;
                        let ret_ty = if ret_ty_expected != Type::Void {
                            ret_ty_expected
                        } else {
                            self.infer_expr_type(expr).unwrap_or(Type::Int)
                        };
                        let c_ty = self.c_type(&ret_ty);
                        self.write_indent();
                        let _ = writeln!(self.out, "{{");
                        self.indent += 1;
                        self.write_indent();
                        let _ = writeln!(self.out, "{c_ty} aware_ret_tmp = {ret_code};");
                        for frame in active_mocks.iter().rev() {
                            for (bridge_fn, saved_var) in frame.iter().rev() {
                                self.write_indent();
                                let _ = writeln!(self.out, "aware_mock_{bridge_fn} = {saved_var};");
                            }
                        }
                        if let Some(loan_frame) = outer_loan {
                            self.write_indent();
                            let _ = writeln!(
                                self.out,
                                "aware_loan_unwind_to({loan_frame}.prev);"
                            );
                        }
                        if let Some(saved_brief) = outer_brief {
                            self.write_indent();
                            let _ = writeln!(self.out, "aware_brief_depth -= {brief_count}u;");
                            self.write_indent();
                            let _ = writeln!(self.out, "aware_brief_offset = {saved_brief};");
                        }
                        if let Some(outer_frame) = outer_setjmp_frame {
                            self.write_indent();
                            let _ = writeln!(
                                self.out,
                                "aware_try_top = {}.prev;",
                                outer_frame.frame_var
                            );
                        }
                        for snap_var in active_snaps {
                            self.write_indent();
                            let _ = writeln!(self.out, "free({snap_var});");
                        }
                        self.write_indent();
                        self.out.push_str("return aware_ret_tmp;\n");
                        self.indent -= 1;
                        self.write_indent();
                        self.out.push_str("}\n");
                    } else {
                        for frame in active_mocks.iter().rev() {
                            for (bridge_fn, saved_var) in frame.iter().rev() {
                                self.write_indent();
                                let _ = writeln!(self.out, "aware_mock_{bridge_fn} = {saved_var};");
                            }
                        }
                        if let Some(loan_frame) = outer_loan {
                            self.write_indent();
                            let _ = writeln!(
                                self.out,
                                "aware_loan_unwind_to({loan_frame}.prev);"
                            );
                        }
                        if let Some(saved_brief) = outer_brief {
                            self.write_indent();
                            let _ = writeln!(self.out, "aware_brief_depth -= {brief_count}u;");
                            self.write_indent();
                            let _ = writeln!(self.out, "aware_brief_offset = {saved_brief};");
                        }
                        if let Some(outer_frame) = outer_setjmp_frame {
                            self.write_indent();
                            let _ = writeln!(
                                self.out,
                                "aware_try_top = {}.prev;",
                                outer_frame.frame_var
                            );
                        }
                        for snap_var in active_snaps {
                            self.write_indent();
                            let _ = writeln!(self.out, "free({snap_var});");
                        }
                        self.write_indent();
                        self.out.push_str("return;\n");
                    }
                } else if let Some(expr) = value {
                    let ret_code = self.emit_expr_as_type(
                        expr,
                        &ret_ty_expected,
                        "return",
                        span.line,
                    )?;
                    self.write_indent();
                    let _ = writeln!(self.out, "return {ret_code};");
                } else {
                    self.write_indent();
                    self.out.push_str("return;\n");
                }
            }
            Stmt::Fail { message, .. } => {
                let msg_code = match message {
                    Some(expr) => self.emit_expr(expr)?,
                    None => "aware_str(\"fail\")".to_string(),
                };
                self.write_indent();
                let _ = writeln!(self.out, "aware_fail({msg_code});");
            }
            Stmt::Expr { expr, .. } => {
                let code = self.emit_expr(expr)?;
                self.write_indent();
                let _ = writeln!(self.out, "{code};");
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------------------
    // Expressions
    // ------------------------------------------------------------------------

    fn emit_expr(&self, expr: &Expr) -> Result<String, CodegenError> {
        match expr {
            Expr::IntLit(v, _) => Ok(format!("{v}LL")),
            Expr::FloatLit(v, _) => Ok(format!("{v:?}")),
            Expr::BoolLit(b, _) => Ok(if *b { "true" } else { "false" }.to_string()),
            Expr::StringLit(s, _) => Ok(format!("aware_str(\"{}\")", escape_c_string(s))),
            Expr::Ident(name, _) => {
                if self.param_ref_mode(name).is_some() {
                    Ok(format!("(*aware_v_{name})"))
                } else if self.lookup_local_var_type(name).is_some() {
                    Ok(format!("aware_v_{name}"))
                } else if self.const_types.contains_key(name) {
                    Ok(format!("aware_c_{name}"))
                } else {
                    Ok(format!("aware_v_{name}"))
                }
            }
            Expr::Path { segments, .. } => {
                if segments.len() == 2 && self.enum_names.contains(&segments[0]) {
                    Ok(format!(
                        "((AwareEnum_{0}){{ .tag = AWARE_TAG_{0}_{1} }})",
                        segments[0], segments[1]
                    ))
                } else {
                    Err(CodegenError {
                        message: format!(
                            "unresolved qualified path '{}' in Stage 4 codegen",
                            segments.join("::")
                        ),
                    })
                }
            }
            Expr::ListNew { elem_ty, .. } => match elem_ty {
                Some(inner) => Ok(format!(
                    "aware_list_{}_new()",
                    c_type_suffix(inner, &self.const_int_values)
                )),
                None => Err(CodegenError {
                    message: "untyped 'List.new()' requires a 'List<T>' type annotation or 'List<T>.new()'".to_string(),
                }),
            },
            Expr::StrFrom { len, value, span } => {
                let cap = self.resolve_array_len(len);
                let src_view = self.emit_expr_as_aware_string(value)?;
                let src_file_c = self.current_source_file_c();
                Ok(format!(
                    "aware_fstr_make_{cap}({src_view}, \"Str<{cap}>.from\", {src_file_c}, {})",
                    span.line
                ))
            }
            Expr::ArrayLit { elements, .. } => {
                let elem_ty = elements
                    .first()
                    .and_then(|e| self.infer_expr_type(e))
                    .ok_or_else(|| CodegenError {
                        message: "could not infer element type for array literal".to_string(),
                    })?;
                let suffix = c_type_suffix(&elem_ty, &self.const_int_values);
                let len = elements.len();
                let mut parts = Vec::with_capacity(len);
                for elem in elements {
                    parts.push(self.emit_expr(elem)?);
                }
                Ok(format!(
                    "((AwareArray_{suffix}_{len}){{ .data = {{ {} }} }})",
                    parts.join(", ")
                ))
            }
            Expr::ArrayRepeat { value, len, .. } => {
                let elem_ty = self.infer_expr_type(value).ok_or_else(|| CodegenError {
                    message: "could not infer element type for array repeat literal".to_string(),
                })?;
                let suffix = c_type_suffix(&elem_ty, &self.const_int_values);
                let n = self.resolve_array_len(len);
                let val_code = self.emit_expr(value)?;
                Ok(format!("aware_arr_repeat_{suffix}_{n}({val_code})"))
            }
            Expr::StructLit { name, fields, .. } => {
                let mut inits = Vec::with_capacity(fields.len());
                for (fname, fexpr, fspan) in fields {
                    let val = if let Some(expected_ty) = self
                        .struct_field_types
                        .get(&(name.clone(), fname.clone()))
                        .map(|t| self.resolve_type(t))
                    {
                        self.emit_expr_as_type(
                            fexpr,
                            &expected_ty,
                            &format!("{name}.{fname}"),
                            fspan.line,
                        )?
                    } else {
                        self.emit_expr(fexpr)?
                    };
                    inits.push(format!(".f_{fname} = {val}"));
                }
                if inits.is_empty() {
                    Ok(format!("((AwareStruct_{name}){{ 0 }})"))
                } else {
                    Ok(format!("((AwareStruct_{name}){{ {} }})", inits.join(", ")))
                }
            }
            Expr::Alive { target, .. } => {
                let inner = self.emit_expr(target)?;
                Ok(format!("aware_alive({inner})"))
            }
            Expr::Unary { op, operand, .. } => {
                let inner = self.emit_expr(operand)?;
                match op {
                    UnaryOp::Neg => Ok(format!("(-{inner})")),
                    UnaryOp::Not => Ok(format!("(!{inner})")),
                    UnaryOp::BitNot => Ok(format!("aware_bit_not_i64({inner})")),
                }
            }
            Expr::Cast {
                expr, target_ty, ..
            } => {
                let inner = self.emit_expr(expr)?;
                match target_ty {
                    Type::Int => Ok(format!("((int64_t)({inner}))")),
                    Type::Float => Ok(format!("((double)({inner}))")),
                    other => Err(CodegenError {
                        message: format!("unsupported cast target '{other}' in Stage 4 codegen"),
                    }),
                }
            }
            Expr::Binary {
                left,
                op,
                right,
                span,
            } => {
                let lt = self.infer_expr_type(left);
                let rt = self.infer_expr_type(right);
                let is_str = matches!(lt, Some(Type::String | Type::FixedStr(_)))
                    || matches!(rt, Some(Type::String | Type::FixedStr(_)));

                if is_str {
                    let l_str = self.emit_expr_as_aware_string(left)?;
                    let r_str = self.emit_expr_as_aware_string(right)?;
                    match op {
                        BinaryOp::Add => {
                            let src_file_c = self.current_source_file_c();
                            return Ok(format!(
                                "aware_str_concat({l_str}, {r_str}, {src_file_c}, {})",
                                span.line
                            ));
                        }
                        BinaryOp::Eq => return Ok(format!("aware_str_eq({l_str}, {r_str})")),
                        BinaryOp::Neq => return Ok(format!("(!aware_str_eq({l_str}, {r_str}))")),
                        _ => {}
                    }
                }

                let l = self.emit_expr(left)?;
                let r = self.emit_expr(right)?;

                if matches!(op, BinaryOp::Eq | BinaryOp::Neq) {
                    if let Some(Type::Named(ename)) = lt.as_ref().or(rt.as_ref()) {
                        if self.enum_names.contains(ename) {
                            return match op {
                                BinaryOp::Eq => Ok(format!("aware_enum_eq_{ename}({l}, {r})")),
                                BinaryOp::Neq => Ok(format!("(!aware_enum_eq_{ename}({l}, {r}))")),
                                _ => unreachable!(),
                            };
                        }
                    }
                }

                if *op == BinaryOp::Shl {
                    return Ok(format!("aware_bit_shl_i64({l}, {r})"));
                }
                if *op == BinaryOp::Shr {
                    return Ok(format!("aware_bit_shr_i64({l}, {r})"));
                }
                if matches!(op, BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor) {
                    let bsym = match op {
                        BinaryOp::BitAnd => "&",
                        BinaryOp::BitOr => "|",
                        BinaryOp::BitXor => "^",
                        _ => unreachable!(),
                    };
                    return Ok(format!("((int64_t)(((uint64_t)({l})) {bsym} ((uint64_t)({r}))))"));
                }

                let sym = match op {
                    BinaryOp::Or => "||",
                    BinaryOp::And => "&&",
                    BinaryOp::Eq => "==",
                    BinaryOp::Neq => "!=",
                    BinaryOp::Lt => "<",
                    BinaryOp::LtEq => "<=",
                    BinaryOp::Gt => ">",
                    BinaryOp::GtEq => ">=",
                    BinaryOp::Add => "+",
                    BinaryOp::Sub => "-",
                    BinaryOp::Mul => "*",
                    BinaryOp::Div => "/",
                    BinaryOp::Mod => "%",
                    BinaryOp::BitOr
                    | BinaryOp::BitXor
                    | BinaryOp::BitAnd
                    | BinaryOp::Shl
                    | BinaryOp::Shr => unreachable!(),
                };
                Ok(format!("({l} {sym} {r})"))
            }
            Expr::Call { callee, args, span } => {
                // Enum payload constructors via `Enum::Variant(val)`
                if let Expr::Path { segments, .. } = callee.as_ref() {
                    if segments.len() == 2 && self.enum_names.contains(&segments[0]) {
                        let name = &segments[0];
                        let field = &segments[1];
                        let val = self.emit_expr(&args[0])?;
                        return Ok(format!(
                            "((AwareEnum_{name}){{ .tag = AWARE_TAG_{name}_{field}, .payload = {{ .v_{field} = {val} }} }})"
                        ));
                    }
                }
                // Lease runtime intrinsics & enum payload constructors
                if let Expr::FieldAccess { object, field, .. } = callee.as_ref() {
                    if let Expr::Ident(name, _) = object.as_ref() {
                        if self.enum_names.contains(name) {
                            let val = self.emit_expr(&args[0])?;
                            return Ok(format!(
                                "((AwareEnum_{name}){{ .tag = AWARE_TAG_{name}_{field}, .payload = {{ .v_{field} = {val} }} }})"
                            ));
                        }
                        if self.lease_names.contains(name) {
                            let comp = name;
                            match field.as_str() {
                                "spawn" => {
                                    if args.len() != 1 {
                                        return Err(CodegenError {
                                            message: format!(
                                                "'{comp}.spawn' expects exactly 1 argument (ttl ticks), found {}",
                                                args.len()
                                            ),
                                        });
                                    }
                                    let ttl = self.emit_expr(&args[0])?;
                                    return Ok(format!("aware_lease_spawn_{comp}({ttl})"));
                                }
                                "tick" => {
                                    if !args.is_empty() {
                                        return Err(CodegenError {
                                            message: format!(
                                                "'{comp}.tick' expects 0 arguments, found {}",
                                                args.len()
                                            ),
                                        });
                                    }
                                    return Ok(format!("aware_lease_tick_{comp}()"));
                                }
                                _ => {}
                            }
                        }
                    }

                    // Dynamic List<T> method lowering
                    if let Some(Type::List(elem_ty)) = self.infer_expr_type(object) {
                        let suffix = c_type_suffix(&elem_ty, &self.const_int_values);
                        let recv = self.emit_expr(object)?;
                        return match field.as_str() {
                            "push" => {
                                let val = self.emit_expr(&args[0])?;
                                Ok(format!("aware_list_{suffix}_push(&{recv}, {val})"))
                            }
                            "get" => {
                                let idx = self.emit_expr(&args[0])?;
                                let src_file_c = self.current_source_file_c();
                                Ok(format!(
                                    "aware_list_{suffix}_get(&{recv}, {idx}, {src_file_c}, {})",
                                    span.line
                                ))
                            }
                            "set" => {
                                let idx = self.emit_expr(&args[0])?;
                                let val = self.emit_expr(&args[1])?;
                                let src_file_c = self.current_source_file_c();
                                Ok(format!(
                                    "aware_list_{suffix}_set(&{recv}, {idx}, {val}, {src_file_c}, {})",
                                    span.line
                                ))
                            }
                            "len" => Ok(format!("aware_list_{suffix}_len(&{recv})")),
                            "clear" => Ok(format!("aware_list_{suffix}_clear(&{recv})")),
                            other => Err(CodegenError {
                                message: format!("unknown List<{elem_ty}> method '.{other}'"),
                            }),
                        };
                    }
                    // String / Str<N> method lowering
                    if let Some(obj_ty) = self.infer_expr_type(object) {
                        if let Type::FixedStr(cap_len) = &obj_ty {
                            let cap = self.resolve_array_len(cap_len);
                            match field.as_str() {
                                "copy" => {
                                    let recv = self.emit_expr(object)?;
                                    let src_view = self.emit_expr_as_aware_string(&args[0])?;
                                    let desc = expr_target_label(object);
                                    let src_file_c = self.current_source_file_c();
                                    return Ok(format!(
                                        "aware_fstr_copy_checked(({recv}).data, &({recv}).len, {cap}u, {src_view}, \"{}\", {src_file_c}, {})",
                                        escape_c_string(&desc),
                                        span.line
                                    ));
                                }
                                "len" => {
                                    let recv = self.emit_expr(object)?;
                                    return Ok(format!("((int64_t)(({recv}).len))"));
                                }
                                _ => {}
                            }
                        }
                        if matches!(obj_ty, Type::Slice(_)) && field == "len" {
                            let recv = self.emit_expr(object)?;
                            return Ok(format!("(({recv}).len)"));
                        }
                        if let Type::Array(_, len) = &obj_ty {
                            if field == "len" {
                                let n = self.resolve_array_len(len);
                                return Ok(format!("{n}LL"));
                            }
                        }
                        if matches!(obj_ty, Type::String | Type::FixedStr(_)) {
                            let recv = self.emit_expr_as_aware_string(object)?;
                            let src_file_c = self.current_source_file_c();
                            return match field.as_str() {
                                "len" => Ok(format!("aware_str_len({recv})")),
                                "slice" => {
                                    let start = self.emit_expr(&args[0])?;
                                    let end = self.emit_expr(&args[1])?;
                                    Ok(format!(
                                        "aware_str_slice({recv}, {start}, {end}, {src_file_c}, {})",
                                        span.line
                                    ))
                                }
                                "contains" => {
                                    let sub = self.emit_expr_as_aware_string(&args[0])?;
                                    Ok(format!("aware_str_contains({recv}, {sub})"))
                                }
                                "find" => {
                                    let sub = self.emit_expr_as_aware_string(&args[0])?;
                                    Ok(format!("aware_str_find({recv}, {sub})"))
                                }
                                "find_from" => {
                                    let sub = self.emit_expr_as_aware_string(&args[0])?;
                                    let start = self.emit_expr(&args[1])?;
                                    Ok(format!(
                                        "aware_str_find_from({recv}, {sub}, {start}, {src_file_c}, {})",
                                        span.line
                                    ))
                                }
                                "starts_with" => {
                                    let pre = self.emit_expr_as_aware_string(&args[0])?;
                                    Ok(format!("aware_str_starts_with({recv}, {pre})"))
                                }
                                "byte_at" => {
                                    let idx = self.emit_expr(&args[0])?;
                                    Ok(format!(
                                        "aware_str_byte_at({recv}, {idx}, {src_file_c}, {})",
                                        span.line
                                    ))
                                }
                                "char_at" => {
                                    let idx = self.emit_expr(&args[0])?;
                                    Ok(format!(
                                        "aware_str_char_at({recv}, {idx}, {src_file_c}, {})",
                                        span.line
                                    ))
                                }
                                other => Err(CodegenError {
                                    message: format!("unknown {obj_ty} method '.{other}'"),
                                }),
                            };
                        }
                    }
                }

                if let Expr::Ident(name, _) = callee.as_ref() {
                    let src_file_c = self.current_source_file_c();
                    if name == "int_to_str" {
                        let a0 = self.emit_expr(&args[0])?;
                        return Ok(format!(
                            "aware_int_to_str({a0}, {src_file_c}, {})",
                            span.line
                        ));
                    }
                    if name == "float_to_str" {
                        let a0 = self.emit_expr(&args[0])?;
                        return Ok(format!(
                            "aware_float_to_str({a0}, {src_file_c}, {})",
                            span.line
                        ));
                    }
                    if name == "float_to_str_fixed" {
                        let a0 = self.emit_expr(&args[0])?;
                        let a1 = self.emit_expr(&args[1])?;
                        return Ok(format!(
                            "aware_float_to_str_fixed({a0}, {a1}, {src_file_c}, {})",
                            span.line
                        ));
                    }
                    if name == "str_to_int" {
                        let a0 = self.emit_expr_as_aware_string(&args[0])?;
                        return Ok(format!("aware_str_to_int({a0}, {src_file_c}, {})", span.line));
                    }
                    if name == "assert" {
                        let cond = self.emit_expr(&args[0])?;
                        let msg = if args.len() == 2 {
                            self.emit_expr_as_aware_string(&args[1])?
                        } else {
                            format!(
                                "aware_str(\"assertion failed at {}:{}\")",
                                escape_c_string(&self.current_source_file),
                                span.line
                            )
                        };
                        return Ok(format!("aware_assert(({cond}), {msg})"));
                    }
                    if name == "file_read" {
                        let a0 = self.emit_expr_as_aware_string(&args[0])?;
                        return Ok(format!(
                            "aware_file_read({a0}, {src_file_c}, {})",
                            span.line
                        ));
                    }
                    if name == "file_read_bytes" {
                        let a0 = self.emit_expr_as_aware_string(&args[0])?;
                        return Ok(format!(
                            "aware_file_read_bytes({a0}, {src_file_c}, {})",
                            span.line
                        ));
                    }
                    if name == "file_write" {
                        let a0 = self.emit_expr_as_aware_string(&args[0])?;
                        let a1 = self.emit_expr_as_aware_string(&args[1])?;
                        return Ok(format!(
                            "aware_file_write({a0}, {a1}, {src_file_c}, {})",
                            span.line
                        ));
                    }
                    if name == "file_write_bytes" {
                        let a0 = self.emit_expr_as_aware_string(&args[0])?;
                        let a1 = self.emit_expr(&args[1])?;
                        match self.infer_expr_type(&args[1]).map(|t| self.resolve_type(&t)) {
                            Some(Type::Array(inner, len)) if matches!(inner.as_ref(), Type::Int) => {
                                let n = self.resolve_array_len(&len);
                                return Ok(format!(
                                    "aware_file_write_bytes({a0}, ((AwareArray_Int_{n}[]){{ {a1} }}[0]).data, {n}u, {src_file_c}, {})",
                                    span.line
                                ));
                            }
                            Some(Type::Slice(inner)) if matches!(inner.as_ref(), Type::Int) => {
                                return Ok(format!(
                                    "aware_file_write_bytes({a0}, ({a1}).ptr, (size_t)(({a1}).len), {src_file_c}, {})",
                                    span.line
                                ));
                            }
                            Some(Type::List(inner)) if matches!(inner.as_ref(), Type::Int) => {
                                return Ok(format!(
                                    "aware_file_write_bytes_list({a0}, {a1}, {src_file_c}, {})",
                                    span.line
                                ));
                            }
                            other => {
                                return Err(CodegenError {
                                    message: format!(
                                        "file_write_bytes expects '[Int; N]' or 'List<Int>' data argument, found {other:?}"
                                    ),
                                });
                            }
                        }
                    }
                    let mut arg_strs = Vec::with_capacity(args.len());
                    let param_modes = self.fn_param_modes.get(name);
                    if let Some(param_tys) = self.fn_param_types.get(name) {
                        for (idx, arg) in args.iter().enumerate() {
                            let mode = param_modes
                                .and_then(|ms| ms.get(idx).copied())
                                .unwrap_or(ParamMode::Value);
                            if let Some(pty) = param_tys.get(idx) {
                                let resolved_pty = self.resolve_type(pty);
                                match mode {
                                    ParamMode::Value => {
                                        arg_strs.push(self.emit_expr_as_type(
                                            arg,
                                            &resolved_pty,
                                            &format!("{name}(arg{idx})"),
                                            arg.span().line,
                                        )?);
                                    }
                                    ParamMode::In | ParamMode::InOut => {
                                        if let Type::Slice(slice_elem) = &resolved_pty {
                                            let suffix =
                                                c_type_suffix(slice_elem, &self.const_int_values);
                                            let slice_c_ty = if mode == ParamMode::In {
                                                format!("AwareConstSlice_{suffix}")
                                            } else {
                                                format!("AwareSlice_{suffix}")
                                            };
                                            let arg_ty = self
                                                .infer_expr_type(arg)
                                                .map(|t| self.resolve_type(&t));
                                            match arg_ty {
                                                Some(Type::Slice(_)) => {
                                                    let val = self.emit_expr(arg)?;
                                                    let arg_is_const = match arg {
                                                        Expr::Ident(aname, _) => {
                                                            self.slice_param_mode(aname)
                                                                == Some(ParamMode::In)
                                                        }
                                                        _ => false,
                                                    };
                                                    if mode == ParamMode::In && !arg_is_const {
                                                        arg_strs.push(format!(
                                                            "(({slice_c_ty}){{ .ptr = ({val}).ptr, .len = ({val}).len }})"
                                                        ));
                                                    } else {
                                                        arg_strs.push(val);
                                                    }
                                                }
                                                Some(Type::Array(elem_ty, arr_len)) => {
                                                    let n = self.resolve_array_len(&arr_len);
                                                    if let Expr::Ident(aname, _) = arg {
                                                        if self.param_ref_mode(aname).is_some() {
                                                            arg_strs.push(format!(
                                                                "(({slice_c_ty}){{ .ptr = aware_v_{aname}->data, .len = {n}LL }})"
                                                            ));
                                                            continue;
                                                        }
                                                    }
                                                    if matches!(
                                                        arg,
                                                        Expr::Ident(_, _)
                                                            | Expr::FieldAccess { .. }
                                                            | Expr::Index { .. }
                                                    ) {
                                                        let lval = self.emit_expr(arg)?;
                                                        arg_strs.push(format!(
                                                            "(({slice_c_ty}){{ .ptr = ({lval}).data, .len = {n}LL }})"
                                                        ));
                                                    } else {
                                                        let arr_ty = Type::Array(elem_ty, arr_len);
                                                        let c_arr_ty = self.c_type(&arr_ty);
                                                        let rval = self.emit_expr_as_type(
                                                            arg,
                                                            &arr_ty,
                                                            &format!("{name}(arg{idx})"),
                                                            arg.span().line,
                                                        )?;
                                                        arg_strs.push(format!(
                                                            "(({slice_c_ty}){{ .ptr = ((const {c_arr_ty}[]){{ {rval} }}[0]).data, .len = {n}LL }})"
                                                        ));
                                                    }
                                                }
                                                other => {
                                                    return Err(CodegenError {
                                                        message: format!(
                                                            "cannot pass argument of type {other:?} to slice parameter '{resolved_pty}'"
                                                        ),
                                                    });
                                                }
                                            }
                                            continue;
                                        }
                                        if let Expr::Ident(aname, _) = arg {
                                            if self.param_ref_mode(aname).is_some() {
                                                arg_strs.push(format!("aware_v_{aname}"));
                                                continue;
                                            }
                                        }
                                        if matches!(
                                            arg,
                                            Expr::Ident(_, _)
                                                | Expr::FieldAccess { .. }
                                                | Expr::Index { .. }
                                        ) {
                                            let lval = self.emit_expr(arg)?;
                                            arg_strs.push(format!("&({lval})"));
                                        } else {
                                            let c_ty = self.c_type(&resolved_pty);
                                            let rval = self.emit_expr_as_type(
                                                arg,
                                                &resolved_pty,
                                                &format!("{name}(arg{idx})"),
                                                arg.span().line,
                                            )?;
                                            arg_strs.push(format!(
                                                "&((const {c_ty}[]){{ {rval} }}[0])"
                                            ));
                                        }
                                    }
                                }
                            } else {
                                arg_strs.push(self.emit_expr(arg)?);
                            }
                        }
                    } else {
                        for arg in args {
                            arg_strs.push(self.emit_expr(arg)?);
                        }
                    }
                    let joined = arg_strs.join(", ");
                    if matches!(
                        name.as_str(),
                        "sqrt"
                            | "sin"
                            | "cos"
                            | "tan"
                            | "floor"
                            | "ceil"
                            | "round"
                            | "trunc"
                            | "asin"
                            | "acos"
                            | "log"
                            | "exp"
                            | "atan2"
                            | "pow"
                            | "fmod"
                    ) {
                        return Ok(format!("{name}({joined})"));
                    }
                    if name == "to_float" {
                        return Ok(format!("((double)({joined}))"));
                    }
                    if name == "to_int" {
                        return Ok(format!("((int64_t)({joined}))"));
                    }
                    if name == "abs" {
                        let is_f = args
                            .first()
                            .is_some_and(|a| self.infer_expr_type(a) == Some(Type::Float));
                        return Ok(if is_f {
                            format!("aware_abs_f64({joined})")
                        } else {
                            format!("aware_abs_i64({joined})")
                        });
                    }
                    if name == "min" {
                        let is_f = args
                            .first()
                            .is_some_and(|a| self.infer_expr_type(a) == Some(Type::Float));
                        return Ok(if is_f {
                            format!("aware_min_f64({joined})")
                        } else {
                            format!("aware_min_i64({joined})")
                        });
                    }
                    if name == "max" {
                        let is_f = args
                            .first()
                            .is_some_and(|a| self.infer_expr_type(a) == Some(Type::Float));
                        return Ok(if is_f {
                            format!("aware_max_f64({joined})")
                        } else {
                            format!("aware_max_i64({joined})")
                        });
                    }
                    if name == "clamp" {
                        let is_f = args
                            .first()
                            .is_some_and(|a| self.infer_expr_type(a) == Some(Type::Float));
                        return Ok(if is_f {
                            format!("aware_math_clamp_f64({joined})")
                        } else {
                            format!("aware_math_clamp_i64({joined})")
                        });
                    }
                    if self.extern_names.contains(name) {
                        Ok(format!("{name}({joined})"))
                    } else {
                        Ok(format!("aware_fn_{name}({joined})"))
                    }
                } else {
                    let mut arg_strs = Vec::with_capacity(args.len());
                    for arg in args {
                        arg_strs.push(self.emit_expr(arg)?);
                    }
                    let joined = arg_strs.join(", ");
                    let callee_code = self.emit_expr(callee)?;
                    Ok(format!("{callee_code}({joined})"))
                }
            }
            Expr::FieldAccess {
                object,
                field,
                span,
            } => match object.as_ref() {
                // `Position[idx].x` -> `aware_soa_Position.f_x[...]` or `pts[idx].x` -> `(pts.data[...]).f_x`
                Expr::Index {
                    object: arr, index, ..
                } => {
                    if let Expr::Ident(comp, _) = arr.as_ref() {
                        if self.soa_names.contains(comp) {
                            let idx_code = self.emit_expr(index)?;
                            let cap_expr = self
                                .soa_cap_exprs
                                .get(comp)
                                .map(String::as_str)
                                .unwrap_or("AWARE_SOA_CAPACITY");
                            let idx_expr = if self.in_clamp_for(comp) {
                                format!("aware_clamp_soa_idx({idx_code}, {cap_expr})")
                            } else if self.in_checked_soa_for(comp) {
                                let src_file_c = self.current_source_file_c();
                                format!(
                                    "aware_check_soa_idx(\"{comp}\", {idx_code}, {cap_expr}, {src_file_c}, {})",
                                    span.line
                                )
                            } else {
                                format!("(size_t)({idx_code})")
                            };
                            return Ok(format!("aware_soa_{comp}.f_{field}[{idx_expr}]"));
                        }
                    }
                    if let Some(Type::Named(sname)) = self.infer_expr_type(object) {
                        if self.struct_names.contains(&sname) {
                            let obj_code = self.emit_expr(object)?;
                            return Ok(format!("({obj_code}).f_{field}"));
                        }
                    }
                    Err(CodegenError {
                        message: format!(
                            "unsupported indexed field access '.{field}' in Stage 4 codegen"
                        ),
                    })
                }
                // `Health.hp` (SoA), `Command.Reset` (enum unit variant), `proj.vx` (lease), or `val.field` (struct)
                Expr::Ident(name, _) => {
                    if self.enum_names.contains(name) {
                        return Ok(format!(
                            "((AwareEnum_{name}){{ .tag = AWARE_TAG_{name}_{field} }})"
                        ));
                    }
                    if self.soa_names.contains(name) {
                        return Ok(format!("aware_soa_{name}.f_{field}[0]"));
                    }
                    if let Some(Type::Named(ty_name)) = self.lookup_var_type(name) {
                        if self.lease_names.contains(ty_name) {
                            return Ok(format!(
                                "aware_lease_{ty_name}.f_{field}[aware_v_{name}.slot]"
                            ));
                        }
                        if self.struct_names.contains(ty_name) {
                            if self.param_ref_mode(name).is_some() {
                                return Ok(format!("aware_v_{name}->f_{field}"));
                            }
                            return Ok(format!("aware_v_{name}.f_{field}"));
                        }
                        if self.soa_names.contains(ty_name) {
                            return Ok(format!(
                                "aware_soa_{ty_name}.f_{field}[(size_t)aware_v_{name}]"
                            ));
                        }
                    }
                    Err(CodegenError {
                        message: format!(
                            "cannot lower field access '{name}.{field}': unknown component, struct, enum, or handle type"
                        ),
                    })
                }
                other => {
                    if let Some(Type::Named(sname)) = self.infer_expr_type(other) {
                        if self.struct_names.contains(&sname) {
                            let obj_code = self.emit_expr(other)?;
                            return Ok(format!("({obj_code}).f_{field}"));
                        }
                    }
                    Err(CodegenError {
                        message: format!("unsupported field access '.{field}' in Stage 4 codegen"),
                    })
                }
            },
            Expr::Index {
                object,
                index,
                span,
            } => {
                let obj = self.emit_expr(object)?;
                let idx = self.emit_expr(index)?;
                if let Some(Type::Array(_, len)) = self.infer_expr_type(object) {
                    let n = self.resolve_array_len(&len);
                    let src_file_c = self.current_source_file_c();
                    Ok(format!(
                        "({obj}).data[aware_arr_idx({idx}, {n}u, {src_file_c}, {})]",
                        span.line
                    ))
                } else if matches!(self.infer_expr_type(object), Some(Type::Slice(_))) {
                    let src_file_c = self.current_source_file_c();
                    Ok(format!(
                        "({obj}).ptr[aware_slice_idx({idx}, ({obj}).len, {src_file_c}, {})]",
                        span.line
                    ))
                } else {
                    Ok(format!("{obj}[(size_t)({idx})]"))
                }
            }
        }
    }

    // ------------------------------------------------------------------------
    // Helpers
    // ------------------------------------------------------------------------

    fn in_clamp_for(&self, comp: &str) -> bool {
        self.active_try_frames
            .last()
            .is_some_and(|f| f.policy == TryPolicy::Clamp && f.components.contains(comp))
    }

    fn in_checked_soa_for(&self, comp: &str) -> bool {
        self.active_try_frames
            .last()
            .is_some_and(|f| f.policy != TryPolicy::Clamp && f.components.contains(comp))
    }

    fn target_component_name(&self, expr: &Expr) -> Option<String> {
        let Expr::FieldAccess { object, .. } = expr else {
            return None;
        };
        match object.as_ref() {
            Expr::Index { object: arr, .. } => {
                if let Expr::Ident(comp, _) = arr.as_ref() {
                    if self.soa_names.contains(comp) {
                        return Some(comp.clone());
                    }
                }
                None
            }
            Expr::Ident(name, _) => {
                if self.soa_names.contains(name) {
                    return Some(name.clone());
                }
                if let Some(Type::Named(ty_name)) = self.lookup_var_type(name) {
                    if self.lease_names.contains(ty_name) || self.soa_names.contains(ty_name) {
                        return Some(ty_name.clone());
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn emit_expr_as_aware_string(&self, expr: &Expr) -> Result<String, CodegenError> {
        let code = self.emit_expr(expr)?;
        if let Some(Type::FixedStr(cap_len)) = self.infer_expr_type(expr) {
            let cap = self.resolve_array_len(&cap_len);
            let is_lvalue = matches!(
                expr,
                Expr::Ident(_, _) | Expr::FieldAccess { .. } | Expr::Index { .. }
            );
            if is_lvalue {
                Ok(format!("aware_fstr_view_{cap}(&({code}))"))
            } else {
                Ok(format!(
                    "aware_fstr_view_{cap}(&((AwareStr_{cap}[]){{ {code} }}[0]))"
                ))
            }
        } else {
            Ok(code)
        }
    }

    fn emit_expr_as_type(
        &self,
        expr: &Expr,
        expected_ty: &Type,
        target_desc: &str,
        line: usize,
    ) -> Result<String, CodegenError> {
        let exp = self.resolve_type(expected_ty);
        match &exp {
            Type::FixedStr(cap_len) => {
                let cap = self.resolve_array_len(cap_len);
                let act = self.infer_expr_type(expr);
                if matches!(&act, Some(Type::FixedStr(src_len)) if self.resolve_array_len(src_len) == cap)
                {
                    return self.emit_expr(expr);
                }
                let src_view = self.emit_expr_as_aware_string(expr)?;
                let src_file_c = self.current_source_file_c();
                Ok(format!(
                    "aware_fstr_make_{cap}({src_view}, \"{}\", {src_file_c}, {line})",
                    escape_c_string(target_desc)
                ))
            }
            Type::String => self.emit_expr_as_aware_string(expr),
            Type::Array(elem_ty, arr_len) => {
                if matches!(elem_ty.as_ref(), Type::FixedStr(_)) {
                    let n = self.resolve_array_len(arr_len);
                    let suffix = c_type_suffix(elem_ty, &self.const_int_values);
                    if let Expr::ArrayLit { elements, .. } = expr {
                        let mut parts = Vec::with_capacity(elements.len());
                        for (idx, elem) in elements.iter().enumerate() {
                            parts.push(self.emit_expr_as_type(
                                elem,
                                elem_ty,
                                &format!("{target_desc}[{idx}]"),
                                elem.span().line,
                            )?);
                        }
                        return Ok(format!(
                            "((AwareArray_{suffix}_{n}){{ .data = {{ {} }} }})",
                            parts.join(", ")
                        ));
                    }
                    if let Expr::ArrayRepeat { value, .. } = expr {
                        let val_code = self.emit_expr_as_type(
                            value,
                            elem_ty,
                            target_desc,
                            value.span().line,
                        )?;
                        return Ok(format!("aware_arr_repeat_{suffix}_{n}({val_code})"));
                    }
                }
                self.emit_expr(expr)
            }
            _ => self.emit_expr(expr),
        }
    }

    fn emit_loop_mock_unwind(&mut self) {
        let base_depth = self.loop_mock_depth_stack.last().copied().unwrap_or(0);
        if self.active_mock_frames.len() <= base_depth {
            return;
        }
        let frames = self.active_mock_frames[base_depth..].to_vec();
        for frame in frames.iter().rev() {
            for (bridge_fn, saved_var) in frame.iter().rev() {
                self.write_indent();
                let _ = writeln!(self.out, "aware_mock_{bridge_fn} = {saved_var};");
            }
        }
    }

    fn emit_loop_loan_unwind(&mut self) {
        let base_depth = self.loop_loan_depth_stack.last().copied().unwrap_or(0);
        if self.active_loan_frames.len() <= base_depth {
            return;
        }
        let outer_loan = self.active_loan_frames[base_depth].clone();
        self.write_indent();
        let _ = writeln!(self.out, "aware_loan_unwind_to({outer_loan}.prev);");
    }

    fn emit_loop_brief_unwind(&mut self) {
        let base_depth = self.loop_brief_depth_stack.last().copied().unwrap_or(0);
        if self.active_brief_frames.len() <= base_depth {
            return;
        }
        let count = self.active_brief_frames.len() - base_depth;
        let outer_saved = self.active_brief_frames[base_depth].clone();
        self.write_indent();
        let _ = writeln!(self.out, "aware_brief_depth -= {count}u;");
        self.write_indent();
        let _ = writeln!(self.out, "aware_brief_offset = {outer_saved};");
    }

    fn emit_loop_try_unwind(&mut self) {
        let base_depth = self.loop_try_depth_stack.last().copied().unwrap_or(0);
        if self.active_try_frames.len() <= base_depth {
            return;
        }
        let inner_frames: Vec<ActiveTryFrame> = self.active_try_frames[base_depth..].to_vec();
        if let Some(outer_in_loop) = inner_frames.iter().find(|f| !f.frame_var.is_empty()) {
            self.write_indent();
            let _ = writeln!(self.out, "aware_try_top = {}.prev;", outer_in_loop.frame_var);
        }
        for frame in inner_frames.iter().rev() {
            for snap in &frame.snap_vars {
                self.write_indent();
                let _ = writeln!(self.out, "free({snap});");
            }
        }
    }

    fn write_indent(&mut self) {
        for _ in 0..self.indent {
            self.out.push_str("    ");
        }
    }

    fn c_type(&self, ty: &Type) -> String {
        match ty {
            Type::Int => "int64_t".to_string(),
            Type::Float => "double".to_string(),
            Type::Bool => "bool".to_string(),
            Type::String => "AwareString".to_string(),
            Type::FixedStr(len) => format!("AwareStr_{}", self.resolve_array_len(len)),
            Type::Void => "void".to_string(),
            Type::List(inner) => format!(
                "AwareList_{}",
                c_type_suffix(inner, &self.const_int_values)
            ),
            Type::Array(inner, len) => format!(
                "AwareArray_{}_{}",
                c_type_suffix(inner, &self.const_int_values),
                self.resolve_array_len(len)
            ),
            Type::Slice(inner) => format!(
                "AwareSlice_{}",
                c_type_suffix(inner, &self.const_int_values)
            ),
            Type::Named(name) => {
                if self.lease_names.contains(name) {
                    format!("AwareLeaseHandle_{name}")
                } else if self.struct_names.contains(name) {
                    format!("AwareStruct_{name}")
                } else if self.enum_names.contains(name) {
                    format!("AwareEnum_{name}")
                } else {
                    "int64_t".to_string()
                }
            }
        }
    }

    fn c_zero_value(&self, ty: &Type) -> String {
        match ty {
            Type::Int => "0LL".to_string(),
            Type::Float => "0.0".to_string(),
            Type::Bool => "false".to_string(),
            Type::String => "aware_str(\"\")".to_string(),
            Type::FixedStr(len) => {
                format!("((AwareStr_{}){{ .data = {{ 0 }}, .len = 0u }})", self.resolve_array_len(len))
            }
            Type::Void => "0".to_string(),
            Type::List(inner) => format!(
                "aware_list_{}_new()",
                c_type_suffix(inner, &self.const_int_values)
            ),
            Type::Array(inner, len) => format!(
                "((AwareArray_{}_{}){{ .data = {{ 0 }} }})",
                c_type_suffix(inner, &self.const_int_values),
                self.resolve_array_len(len)
            ),
            Type::Slice(inner) => format!(
                "((AwareSlice_{}){{ .ptr = NULL, .len = 0LL }})",
                c_type_suffix(inner, &self.const_int_values)
            ),
            Type::Named(name) => {
                if self.lease_names.contains(name) {
                    format!("(AwareLeaseHandle_{name}){{ .slot = 0u, .gen = 0u }}")
                } else if self.struct_names.contains(name) {
                    format!("(AwareStruct_{name}){{ 0 }}")
                } else if self.enum_names.contains(name) {
                    format!("(AwareEnum_{name}){{ .tag = 0 }}")
                } else {
                    "0LL".to_string()
                }
            }
        }
    }

    fn param_ref_mode(&self, name: &str) -> Option<ParamMode> {
        for scope in self.var_scopes.iter().skip(1) {
            if scope.contains_key(name) {
                return None;
            }
        }
        self.ref_params.get(name).copied()
    }

    fn slice_param_mode(&self, name: &str) -> Option<ParamMode> {
        for scope in self.var_scopes.iter().skip(1) {
            if scope.contains_key(name) {
                return None;
            }
        }
        self.slice_params.get(name).copied()
    }

    fn format_c_params(&self, params: &[crate::parser::Param]) -> String {
        if params.is_empty() {
            return "void".to_string();
        }
        params
            .iter()
            .map(|p| match (p.mode, self.resolve_type(&p.ty)) {
                (ParamMode::In, Type::Slice(inner)) => format!(
                    "AwareConstSlice_{} aware_v_{}",
                    c_type_suffix(&inner, &self.const_int_values),
                    p.name
                ),
                (ParamMode::InOut, Type::Slice(inner)) => format!(
                    "AwareSlice_{} aware_v_{}",
                    c_type_suffix(&inner, &self.const_int_values),
                    p.name
                ),
                (ParamMode::Value, _) => format!("{} aware_v_{}", self.c_type(&p.ty), p.name),
                (ParamMode::In, _) => format!("const {} *aware_v_{}", self.c_type(&p.ty), p.name),
                (ParamMode::InOut, _) => format!("{} *aware_v_{}", self.c_type(&p.ty), p.name),
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn lookup_local_var_type(&self, name: &str) -> Option<&Type> {
        for scope in self.var_scopes.iter().rev() {
            if let Some(t) = scope.get(name) {
                return Some(t);
            }
        }
        None
    }

    fn lookup_var_type(&self, name: &str) -> Option<&Type> {
        self.lookup_local_var_type(name)
            .or_else(|| self.const_types.get(name))
    }

    fn infer_expr_type(&self, expr: &Expr) -> Option<Type> {
        match expr {
            Expr::IntLit(_, _) => Some(Type::Int),
            Expr::FloatLit(_, _) => Some(Type::Float),
            Expr::BoolLit(_, _) | Expr::Alive { .. } => Some(Type::Bool),
            Expr::StringLit(_, _) => Some(Type::String),
            Expr::Ident(name, _) => self.lookup_var_type(name).map(|t| self.resolve_type(t)),
            Expr::Path { segments, .. } => {
                if segments.len() == 2 && self.enum_names.contains(&segments[0]) {
                    Some(Type::Named(segments[0].clone()))
                } else {
                    None
                }
            }
            Expr::ListNew { elem_ty, .. } => {
                elem_ty
                    .as_ref()
                    .map(|t| Type::List(Box::new(self.resolve_type(t))))
            }
            Expr::StrFrom { len, .. } => {
                Some(Type::FixedStr(ArrayLen::Lit(self.resolve_array_len(len))))
            }
            Expr::ArrayLit { elements, .. } => elements.first().and_then(|e| {
                self.infer_expr_type(e)
                    .map(|t| Type::Array(Box::new(t), ArrayLen::Lit(elements.len())))
            }),
            Expr::ArrayRepeat { value, len, .. } => self.infer_expr_type(value).map(|t| {
                Type::Array(Box::new(t), ArrayLen::Lit(self.resolve_array_len(len)))
            }),
            Expr::StructLit { name, .. } => Some(Type::Named(name.clone())),
            Expr::Unary { op, operand, .. } => match op {
                UnaryOp::Not => Some(Type::Bool),
                UnaryOp::Neg => self.infer_expr_type(operand),
                UnaryOp::BitNot => Some(Type::Int),
            },
            Expr::Cast { target_ty, .. } => Some(target_ty.clone()),
            Expr::Binary {
                left, op, right, ..
            } => match op {
                BinaryOp::Or
                | BinaryOp::And
                | BinaryOp::Eq
                | BinaryOp::Neq
                | BinaryOp::Lt
                | BinaryOp::LtEq
                | BinaryOp::Gt
                | BinaryOp::GtEq => Some(Type::Bool),
                BinaryOp::BitOr
                | BinaryOp::BitXor
                | BinaryOp::BitAnd
                | BinaryOp::Shl
                | BinaryOp::Shr => Some(Type::Int),
                BinaryOp::Add
                | BinaryOp::Sub
                | BinaryOp::Mul
                | BinaryOp::Div
                | BinaryOp::Mod => {
                    let lt = self.infer_expr_type(left);
                    let rt = self.infer_expr_type(right);
                    if *op == BinaryOp::Add
                        && (matches!(lt, Some(Type::String | Type::FixedStr(_)))
                            || matches!(rt, Some(Type::String | Type::FixedStr(_))))
                    {
                        Some(Type::String)
                    } else if lt == Some(Type::Float) || rt == Some(Type::Float) {
                        Some(Type::Float)
                    } else {
                        lt.or(rt)
                    }
                }
            },
            Expr::Call { callee, args, .. } => match callee.as_ref() {
                Expr::Ident(name, _) => match name.as_str() {
                    "int_to_str" | "float_to_str" | "float_to_str_fixed" | "file_read" => {
                        Some(Type::String)
                    }
                    "file_read_bytes" => Some(Type::List(Box::new(Type::Int))),
                    "str_to_int" | "to_int" => Some(Type::Int),
                    "file_write" | "file_write_bytes" => Some(Type::Void),
                    "sqrt" | "sin" | "cos" | "tan" | "floor" | "ceil" | "round" | "trunc"
                    | "asin" | "acos" | "log" | "exp" | "atan2" | "pow" | "fmod"
                    | "to_float" => Some(Type::Float),
                    "abs" | "min" | "max" | "clamp" => {
                        args.first().and_then(|a| self.infer_expr_type(a))
                    }
                    _ => self.fn_return_types.get(name).map(|t| self.resolve_type(t)),
                },
                Expr::Path { segments, .. } => {
                    if segments.len() == 2 && self.enum_names.contains(&segments[0]) {
                        Some(Type::Named(segments[0].clone()))
                    } else {
                        None
                    }
                }
                Expr::FieldAccess { object, field, .. } => {
                    if let Expr::Ident(name, _) = object.as_ref() {
                        if self.enum_names.contains(name) {
                            return Some(Type::Named(name.clone()));
                        }
                        if field == "spawn" && self.lease_names.contains(name) {
                            return Some(Type::Named(name.clone()));
                        }
                        if field == "tick" && self.lease_names.contains(name) {
                            return Some(Type::Void);
                        }
                    }
                    match self.infer_expr_type(object) {
                        Some(Type::List(elem_ty)) => match field.as_str() {
                            "get" => Some(self.resolve_type(&elem_ty)),
                            "len" => Some(Type::Int),
                            "push" | "set" | "clear" => Some(Type::Void),
                            _ => None,
                        },
                        Some(Type::String) => match field.as_str() {
                            "len" | "byte_at" | "find" | "find_from" => Some(Type::Int),
                            "slice" | "char_at" => Some(Type::String),
                            "contains" | "starts_with" => Some(Type::Bool),
                            _ => None,
                        },
                        Some(Type::FixedStr(_)) => match field.as_str() {
                            "len" | "byte_at" | "find" | "find_from" => Some(Type::Int),
                            "copy" => Some(Type::Void),
                            "slice" | "char_at" => Some(Type::String),
                            "contains" | "starts_with" => Some(Type::Bool),
                            _ => None,
                        },
                        Some(Type::Slice(_) | Type::Array(_, _)) => match field.as_str() {
                            "len" => Some(Type::Int),
                            _ => None,
                        },
                        _ => None,
                    }
                }
                _ => None,
            },
            Expr::FieldAccess { object, field, .. } => {
                if let Expr::Ident(name, _) = object.as_ref() {
                    if self.enum_names.contains(name) {
                        return Some(Type::Named(name.clone()));
                    }
                    if self.soa_names.contains(name) {
                        return self
                            .comp_field_types
                            .get(&(name.clone(), field.clone()))
                            .map(|t| self.resolve_type(t));
                    }
                    if let Some(Type::Named(ty_name)) = self.lookup_var_type(name) {
                        if let Some(ty) = self
                            .comp_field_types
                            .get(&(ty_name.clone(), field.clone()))
                        {
                            return Some(self.resolve_type(ty));
                        }
                        if let Some(ty) = self
                            .struct_field_types
                            .get(&(ty_name.clone(), field.clone()))
                        {
                            return Some(self.resolve_type(ty));
                        }
                    }
                    return None;
                }
                if let Expr::Index { object: arr, .. } = object.as_ref() {
                    if let Expr::Ident(comp, _) = arr.as_ref() {
                        if let Some(ty) = self.comp_field_types.get(&(comp.clone(), field.clone()))
                        {
                            return Some(self.resolve_type(ty));
                        }
                    }
                }
                if let Some(Type::Named(sname)) = self.infer_expr_type(object) {
                    return self
                        .struct_field_types
                        .get(&(sname, field.clone()))
                        .map(|t| self.resolve_type(t));
                }
                None
            }
            Expr::Index { object, .. } => match self.infer_expr_type(object) {
                Some(Type::Array(elem_ty, _) | Type::Slice(elem_ty)) => {
                    Some(self.resolve_type(&elem_ty))
                }
                _ => None,
            },
        }
    }
    fn emit_parallel_for_stmt(
        &mut self,
        var: &str,
        start: &Expr,
        end: &Expr,
        body: &Block,
    ) -> Result<(), CodegenError> {
        let start_code = self.emit_expr(start)?;
        let end_code = self.emit_expr(end)?;
        let par_id = self.parallel_counter;
        self.parallel_counter += 1;

        let mut visible_outer: HashSet<String> = HashSet::new();
        for scope in &self.var_scopes {
            visible_outer.extend(scope.keys().cloned());
        }
        visible_outer.remove(var);

        let (captured, mutated) =
            collect_parallel_captures(body, var, &visible_outer, &self.fn_param_modes);

        let mut struct_fields: Vec<String> = Vec::new();
        let mut init_fields: Vec<String> = Vec::new();
        let mut worker_binds: Vec<String> = Vec::new();
        let mut worker_root_scope: HashMap<String, Type> = HashMap::new();
        let mut worker_ref_params: HashMap<String, ParamMode> = HashMap::new();
        let mut worker_slice_params: HashMap<String, ParamMode> = HashMap::new();

        for name in &captured {
            let Some(ty) = self.lookup_local_var_type(name).cloned() else {
                continue;
            };
            let resolved_ty = self.resolve_type(&ty);
            let orig_ref = self.param_ref_mode(name);
            let orig_slice = self.slice_param_mode(name);
            let is_mut = mutated.contains(name);

            worker_root_scope.insert(name.clone(), resolved_ty.clone());

            match &resolved_ty {
                Type::Slice(inner) => {
                    let suffix = c_type_suffix(inner, &self.const_int_values);
                    if is_mut || orig_slice == Some(ParamMode::InOut) {
                        struct_fields.push(format!("    AwareSlice_{suffix} f_{name};"));
                        init_fields.push(format!(".f_{name} = aware_v_{name}"));
                        worker_binds.push(format!(
                            "    AwareSlice_{suffix} aware_v_{name} = aware_ctx->f_{name};"
                        ));
                        worker_slice_params.insert(name.clone(), ParamMode::InOut);
                    } else {
                        struct_fields.push(format!("    AwareConstSlice_{suffix} f_{name};"));
                        init_fields.push(format!(".f_{name} = aware_v_{name}"));
                        worker_binds.push(format!(
                            "    AwareConstSlice_{suffix} aware_v_{name} = aware_ctx->f_{name};"
                        ));
                        worker_slice_params.insert(name.clone(), ParamMode::In);
                    }
                }
                Type::Array(_, _) => {
                    let c_ty = self.c_type(&resolved_ty);
                    let ptr_init = if orig_ref.is_some() {
                        format!("aware_v_{name}")
                    } else {
                        format!("&(aware_v_{name})")
                    };
                    if is_mut {
                        struct_fields.push(format!("    {c_ty} *f_{name};"));
                        init_fields.push(format!(".f_{name} = {ptr_init}"));
                        worker_binds.push(format!(
                            "    {c_ty} *aware_v_{name} = aware_ctx->f_{name};"
                        ));
                        worker_ref_params.insert(name.clone(), ParamMode::InOut);
                    } else {
                        struct_fields.push(format!("    const {c_ty} *f_{name};"));
                        init_fields.push(format!(".f_{name} = {ptr_init}"));
                        worker_binds.push(format!(
                            "    const {c_ty} *aware_v_{name} = aware_ctx->f_{name};"
                        ));
                        worker_ref_params.insert(name.clone(), ParamMode::In);
                    }
                }
                Type::Named(sn) if self.struct_names.contains(sn) => {
                    let c_ty = self.c_type(&resolved_ty);
                    let ptr_init = if orig_ref.is_some() {
                        format!("aware_v_{name}")
                    } else {
                        format!("&(aware_v_{name})")
                    };
                    if is_mut {
                        struct_fields.push(format!("    {c_ty} *f_{name};"));
                        init_fields.push(format!(".f_{name} = {ptr_init}"));
                        worker_binds.push(format!(
                            "    {c_ty} *aware_v_{name} = aware_ctx->f_{name};"
                        ));
                        worker_ref_params.insert(name.clone(), ParamMode::InOut);
                    } else {
                        struct_fields.push(format!("    const {c_ty} *f_{name};"));
                        init_fields.push(format!(".f_{name} = {ptr_init}"));
                        worker_binds.push(format!(
                            "    const {c_ty} *aware_v_{name} = aware_ctx->f_{name};"
                        ));
                        worker_ref_params.insert(name.clone(), ParamMode::In);
                    }
                }
                _ => {
                    let c_ty = self.c_type(&resolved_ty);
                    struct_fields.push(format!("    {c_ty} f_{name};"));
                    init_fields.push(format!(".f_{name} = aware_v_{name}"));
                    worker_binds.push(format!(
                        "    {c_ty} aware_v_{name} = aware_ctx->f_{name};"
                    ));
                }
            }
        }

        // Emit outlined context struct and worker body function into `self.parallel_helpers`.
        let saved_out = std::mem::take(&mut self.out);
        let saved_indent = self.indent;
        let saved_var_scopes = std::mem::take(&mut self.var_scopes);
        let saved_ref_params = std::mem::take(&mut self.ref_params);
        let saved_slice_params = std::mem::take(&mut self.slice_params);
        let saved_try = std::mem::take(&mut self.active_try_frames);
        let saved_loop_try = std::mem::take(&mut self.loop_try_depth_stack);
        let saved_brief = std::mem::take(&mut self.active_brief_frames);
        let saved_loop_brief = std::mem::take(&mut self.loop_brief_depth_stack);
        let saved_loan = std::mem::take(&mut self.active_loan_frames);
        let saved_loop_loan = std::mem::take(&mut self.loop_loan_depth_stack);
        let saved_mock = std::mem::take(&mut self.active_mock_frames);
        let saved_loop_mock = std::mem::take(&mut self.loop_mock_depth_stack);
        let saved_line_dir = self.last_line_directive.take();

        let _ = writeln!(self.out, "typedef struct {{");
        if struct_fields.is_empty() {
            let _ = writeln!(self.out, "    int aware_dummy;");
        } else {
            for f in &struct_fields {
                let _ = writeln!(self.out, "{f}");
            }
        }
        let _ = writeln!(self.out, "}} AwareParCtx_{par_id};\n");

        let _ = writeln!(
            self.out,
            "static void aware_par_body_{par_id}(int64_t aware_p_start, int64_t aware_p_end, void *aware_raw_ctx) {{"
        );
        if worker_binds.is_empty() {
            let _ = writeln!(self.out, "    (void)aware_raw_ctx;");
        } else {
            let _ = writeln!(
                self.out,
                "    AwareParCtx_{par_id} *aware_ctx = (AwareParCtx_{par_id} *)aware_raw_ctx;"
            );
            for b in &worker_binds {
                let _ = writeln!(self.out, "{b}");
            }
        }
        let _ = writeln!(
            self.out,
            "    for (int64_t aware_v_{var} = aware_p_start; aware_v_{var} < aware_p_end; ++aware_v_{var}) {{"
        );

        self.var_scopes.push(worker_root_scope);
        let mut loop_scope = HashMap::new();
        loop_scope.insert(var.to_string(), Type::Int);
        self.var_scopes.push(loop_scope);
        self.ref_params = worker_ref_params;
        self.slice_params = worker_slice_params;
        self.indent = 2;

        let mut emit_res = Ok(());
        for s in &body.stmts {
            if let Err(err) = self.emit_stmt(s) {
                emit_res = Err(err);
                break;
            }
        }

        let _ = writeln!(self.out, "    }}");
        let _ = writeln!(self.out, "}}\n");

        let helper_code = std::mem::replace(&mut self.out, saved_out);
        self.indent = saved_indent;
        self.var_scopes = saved_var_scopes;
        self.ref_params = saved_ref_params;
        self.slice_params = saved_slice_params;
        self.active_try_frames = saved_try;
        self.loop_try_depth_stack = saved_loop_try;
        self.active_brief_frames = saved_brief;
        self.loop_brief_depth_stack = saved_loop_brief;
        self.active_loan_frames = saved_loan;
        self.loop_loan_depth_stack = saved_loop_loan;
        self.active_mock_frames = saved_mock;
        self.loop_mock_depth_stack = saved_loop_mock;
        self.last_line_directive = saved_line_dir;

        emit_res?;
        self.parallel_helpers.push_str(&helper_code);

        // Emit fork-join dispatch at the call site.
        self.write_indent();
        self.out.push_str("{\n");
        self.indent += 1;
        self.write_indent();
        let _ = writeln!(self.out, "int64_t aware_par_s_{par_id} = ({start_code});");
        self.write_indent();
        let _ = writeln!(self.out, "int64_t aware_par_e_{par_id} = ({end_code});");
        self.write_indent();
        if init_fields.is_empty() {
            let _ = writeln!(
                self.out,
                "AwareParCtx_{par_id} aware_par_ctx_{par_id} = {{ .aware_dummy = 0 }};"
            );
        } else {
            let _ = writeln!(
                self.out,
                "AwareParCtx_{par_id} aware_par_ctx_{par_id} = {{ {} }};",
                init_fields.join(", ")
            );
        }
        self.write_indent();
        let _ = writeln!(
            self.out,
            "aware_parallel_for(aware_par_s_{par_id}, aware_par_e_{par_id}, aware_par_body_{par_id}, &aware_par_ctx_{par_id});"
        );
        self.indent -= 1;
        self.write_indent();
        self.out.push_str("}\n");
        Ok(())
    }

    fn emit_forall_stmt(
        &mut self,
        params: &[ForallParam],
        runs: Option<u64>,
        seed: Option<u64>,
        body: &Block,
        span: crate::lexer::Span,
    ) -> Result<(), CodegenError> {
        let prop_id = self.prop_counter;
        self.prop_counter += 1;
        let run_count = runs.unwrap_or(100);
        let has_src_seed = seed.is_some();
        let src_seed = seed.unwrap_or(0);

        let mut visible_outer: HashSet<String> = HashSet::new();
        for scope in &self.var_scopes {
            visible_outer.extend(scope.keys().cloned());
        }
        let param_names: HashSet<String> = params.iter().map(|p| p.name.clone()).collect();
        for pname in &param_names {
            visible_outer.remove(pname);
        }

        let (captured, mutated) =
            collect_forall_captures(body, &param_names, &visible_outer, &self.fn_param_modes);

        let mut struct_fields: Vec<String> = Vec::new();
        let mut init_fields: Vec<String> = Vec::new();
        let mut worker_binds: Vec<String> = Vec::new();
        let mut worker_root_scope: HashMap<String, Type> = HashMap::new();
        let mut worker_ref_params: HashMap<String, ParamMode> = HashMap::new();
        let mut worker_slice_params: HashMap<String, ParamMode> = HashMap::new();

        for name in &captured {
            let Some(ty) = self.lookup_local_var_type(name).cloned() else {
                continue;
            };
            let resolved_ty = self.resolve_type(&ty);
            let orig_ref = self.param_ref_mode(name);
            let orig_slice = self.slice_param_mode(name);
            let is_mut = mutated.contains(name);

            worker_root_scope.insert(name.clone(), resolved_ty.clone());

            match &resolved_ty {
                Type::Slice(inner) => {
                    let suffix = c_type_suffix(inner, &self.const_int_values);
                    if is_mut || orig_slice == Some(ParamMode::InOut) {
                        struct_fields.push(format!("    AwareSlice_{suffix} f_{name};"));
                        init_fields.push(format!(".f_{name} = aware_v_{name}"));
                        worker_binds.push(format!(
                            "    AwareSlice_{suffix} aware_v_{name} = aware_ctx->f_{name};"
                        ));
                        worker_slice_params.insert(name.clone(), ParamMode::InOut);
                    } else {
                        struct_fields.push(format!("    AwareConstSlice_{suffix} f_{name};"));
                        init_fields.push(format!(".f_{name} = aware_v_{name}"));
                        worker_binds.push(format!(
                            "    AwareConstSlice_{suffix} aware_v_{name} = aware_ctx->f_{name};"
                        ));
                        worker_slice_params.insert(name.clone(), ParamMode::In);
                    }
                }
                _ if is_mut || matches!(resolved_ty, Type::Array(_, _) | Type::FixedStr(_))
                    || matches!(&resolved_ty, Type::Named(sn) if self.struct_names.contains(sn)) =>
                {
                    let c_ty = self.c_type(&resolved_ty);
                    let ptr_init = if orig_ref.is_some() {
                        format!("aware_v_{name}")
                    } else {
                        format!("&(aware_v_{name})")
                    };
                    if is_mut || orig_ref == Some(ParamMode::InOut) {
                        struct_fields.push(format!("    {c_ty} *f_{name};"));
                        init_fields.push(format!(".f_{name} = {ptr_init}"));
                        worker_binds.push(format!(
                            "    {c_ty} *aware_v_{name} = aware_ctx->f_{name};"
                        ));
                        worker_ref_params.insert(name.clone(), ParamMode::InOut);
                    } else {
                        struct_fields.push(format!("    const {c_ty} *f_{name};"));
                        init_fields.push(format!(".f_{name} = {ptr_init}"));
                        worker_binds.push(format!(
                            "    const {c_ty} *aware_v_{name} = aware_ctx->f_{name};"
                        ));
                        worker_ref_params.insert(name.clone(), ParamMode::In);
                    }
                }
                _ => {
                    let c_ty = self.c_type(&resolved_ty);
                    let val_init = if orig_ref.is_some() {
                        format!("(*aware_v_{name})")
                    } else {
                        format!("aware_v_{name}")
                    };
                    struct_fields.push(format!("    {c_ty} f_{name};"));
                    init_fields.push(format!(".f_{name} = {val_init}"));
                    worker_binds.push(format!("    {c_ty} aware_v_{name} = aware_ctx->f_{name};"));
                }
            }
        }

        let resolved_params: Vec<(String, Type, String)> = params
            .iter()
            .map(|p| {
                let rty = self.resolve_type(&p.ty);
                let c_ty = self.c_type(&rty);
                (p.name.clone(), rty, c_ty)
            })
            .collect();

        let param_sig = resolved_params
            .iter()
            .map(|(name, _, c_ty)| format!("{c_ty} aware_v_{name}"))
            .collect::<Vec<_>>()
            .join(", ");
        let param_fwd = resolved_params
            .iter()
            .map(|(name, _, _)| format!("aware_v_{name}"))
            .collect::<Vec<_>>()
            .join(", ");

        let mut body_mock_bridges: BTreeSet<String> = BTreeSet::new();
        collect_mocked_bridges_in_block(body, &mut body_mock_bridges);

        // Emit outlined context struct, body evaluator, and brief-safe wrapper into `self.prop_helpers`.
        let saved_out = std::mem::take(&mut self.out);
        let saved_indent = self.indent;
        let saved_var_scopes = std::mem::take(&mut self.var_scopes);
        let saved_ref_params = std::mem::take(&mut self.ref_params);
        let saved_slice_params = std::mem::take(&mut self.slice_params);
        let saved_ret_ty = std::mem::replace(&mut self.current_fn_return_type, Type::Bool);
        let saved_try = std::mem::take(&mut self.active_try_frames);
        let saved_loop_try = std::mem::take(&mut self.loop_try_depth_stack);
        let saved_brief = std::mem::take(&mut self.active_brief_frames);
        let saved_loop_brief = std::mem::take(&mut self.loop_brief_depth_stack);
        let saved_loan = std::mem::take(&mut self.active_loan_frames);
        let saved_loop_loan = std::mem::take(&mut self.loop_loan_depth_stack);
        let saved_mock = std::mem::take(&mut self.active_mock_frames);
        let saved_loop_mock = std::mem::take(&mut self.loop_mock_depth_stack);
        let saved_line_dir = self.last_line_directive.take();

        let _ = writeln!(self.out, "typedef struct {{");
        if struct_fields.is_empty() {
            let _ = writeln!(self.out, "    int aware_dummy;");
        } else {
            for f in &struct_fields {
                let _ = writeln!(self.out, "{f}");
            }
        }
        let _ = writeln!(self.out, "}} AwarePropCtx_{prop_id};\n");

        let _ = writeln!(
            self.out,
            "static bool aware_prop_body_{prop_id}({param_sig}, AwarePropCtx_{prop_id} *aware_ctx, char * volatile aware_prop_err_buf, volatile size_t aware_prop_err_cap) {{"
        );
        if worker_binds.is_empty() {
            let _ = writeln!(self.out, "    (void)aware_ctx;");
        } else {
            for b in &worker_binds {
                let _ = writeln!(self.out, "{b}");
            }
        }
        for b in &body_mock_bridges {
            let _ = writeln!(
                self.out,
                "    AwareMockFn_{b} aware_prop_mock_{prop_id}_{b} = aware_mock_{b};"
            );
        }
        let _ = writeln!(self.out, "    AwareTryFrame aware_prop_try;");
        let _ = writeln!(self.out, "    aware_prop_try.error_msg = aware_str(\"\");");
        let _ = writeln!(self.out, "    aware_prop_try.brief_offset = aware_brief_offset;");
        let _ = writeln!(self.out, "    aware_prop_try.brief_depth = aware_brief_depth;");
        let _ = writeln!(self.out, "    aware_prop_try.loan_top = aware_loan_top;");
        let _ = writeln!(self.out, "    aware_prop_try.prev = aware_try_top;");
        let _ = writeln!(self.out, "    aware_try_top = &aware_prop_try;");
        let _ = writeln!(self.out, "    if (setjmp(aware_prop_try.env) == 0) {{");

        self.var_scopes.push(worker_root_scope);
        let mut param_scope = HashMap::new();
        for (name, rty, _) in &resolved_params {
            param_scope.insert(name.clone(), rty.clone());
        }
        self.var_scopes.push(param_scope);
        self.ref_params = worker_ref_params;
        self.slice_params = worker_slice_params;
        self.active_try_frames.push(ActiveTryFrame {
            frame_var: "aware_prop_try".to_string(),
            policy: TryPolicy::Skip,
            components: HashSet::new(),
            snap_vars: Vec::new(),
        });
        self.indent = 2;

        let mut emit_res = Ok(());
        for s in &body.stmts {
            if let Err(err) = self.emit_stmt(s) {
                emit_res = Err(err);
                break;
            }
        }

        let _ = writeln!(self.out, "        aware_try_top = aware_prop_try.prev;");
        let _ = writeln!(self.out, "        return true;");
        let _ = writeln!(self.out, "    }} else {{");
        let _ = writeln!(self.out, "        aware_try_top = aware_prop_try.prev;");
        let _ = writeln!(self.out, "        aware_brief_offset = aware_prop_try.brief_offset;");
        let _ = writeln!(self.out, "        aware_brief_depth = aware_prop_try.brief_depth;");
        let _ = writeln!(self.out, "        aware_loan_unwind_to(aware_prop_try.loan_top);");
        for b in &body_mock_bridges {
            let _ = writeln!(
                self.out,
                "        aware_mock_{b} = aware_prop_mock_{prop_id}_{b};"
            );
        }
        let _ = writeln!(
            self.out,
            "        if (aware_prop_err_buf != NULL && aware_prop_err_cap > 1u) {{"
        );
        let _ = writeln!(self.out, "            size_t aware_en = aware_prop_try.error_msg.len;");
        let _ = writeln!(
            self.out,
            "            if (aware_en >= aware_prop_err_cap) {{ aware_en = aware_prop_err_cap - 1u; }}"
        );
        let _ = writeln!(
            self.out,
            "            if (aware_en > 0u && aware_prop_try.error_msg.ptr != NULL) {{ memcpy(aware_prop_err_buf, aware_prop_try.error_msg.ptr, aware_en); }}"
        );
        let _ = writeln!(self.out, "            aware_prop_err_buf[aware_en] = '\\0';");
        let _ = writeln!(self.out, "        }}");
        let _ = writeln!(self.out, "        return false;");
        let _ = writeln!(self.out, "    }}");
        let _ = writeln!(self.out, "}}\n");

        let _ = writeln!(
            self.out,
            "static bool aware_prop_eval_{prop_id}({param_sig}, AwarePropCtx_{prop_id} *aware_ctx, char *aware_err_buf, size_t aware_err_cap) {{"
        );
        let _ = writeln!(self.out, "    size_t aware_saved_brief = aware_brief_offset;");
        let _ = writeln!(self.out, "    char aware_tmp_err[256];");
        let _ = writeln!(self.out, "    aware_tmp_err[0] = '\\0';");
        let _ = writeln!(
            self.out,
            "    bool aware_ok = aware_prop_body_{prop_id}({param_fwd}, aware_ctx, aware_tmp_err, sizeof(aware_tmp_err));"
        );
        let _ = writeln!(self.out, "    aware_brief_offset = aware_saved_brief;");
        let _ = writeln!(
            self.out,
            "    if (!aware_ok && aware_err_buf != NULL && aware_err_cap > 0u) {{"
        );
        let _ = writeln!(
            self.out,
            "        size_t aware_copy = aware_err_cap < sizeof(aware_tmp_err) ? aware_err_cap : sizeof(aware_tmp_err);"
        );
        let _ = writeln!(self.out, "        memcpy(aware_err_buf, aware_tmp_err, aware_copy);");
        let _ = writeln!(self.out, "        aware_err_buf[aware_err_cap - 1u] = '\\0';");
        let _ = writeln!(self.out, "    }}");
        let _ = writeln!(self.out, "    return aware_ok;");
        let _ = writeln!(self.out, "}}\n");

        let helper_code = std::mem::replace(&mut self.out, saved_out);
        self.indent = saved_indent;
        self.var_scopes = saved_var_scopes;
        self.ref_params = saved_ref_params;
        self.slice_params = saved_slice_params;
        self.current_fn_return_type = saved_ret_ty;
        self.active_try_frames = saved_try;
        self.loop_try_depth_stack = saved_loop_try;
        self.active_brief_frames = saved_brief;
        self.loop_brief_depth_stack = saved_loop_brief;
        self.active_loan_frames = saved_loan;
        self.loop_loan_depth_stack = saved_loop_loan;
        self.active_mock_frames = saved_mock;
        self.loop_mock_depth_stack = saved_loop_mock;
        self.last_line_directive = saved_line_dir;

        emit_res?;
        self.prop_helpers.push_str(&helper_code);

        // Emit the deterministic PRNG loop + coordinate-descent shrinker at the call site.
        let src_file_c = self.current_source_file_c();
        self.write_indent();
        let _ = writeln!(self.out, "{{ /* forall ({} runs) */", run_count);
        self.indent += 1;

        self.write_indent();
        if init_fields.is_empty() {
            let _ = writeln!(
                self.out,
                "AwarePropCtx_{prop_id} aware_pctx_{prop_id} = {{ 0 }};"
            );
        } else {
            let _ = writeln!(
                self.out,
                "AwarePropCtx_{prop_id} aware_pctx_{prop_id} = {{ {} }};",
                init_fields.join(", ")
            );
        }
        self.write_indent();
        let _ = writeln!(
            self.out,
            "uint64_t aware_pseed_{prop_id} = aware_prop_resolve_seed({}, UINT64_C({src_seed}));",
            if has_src_seed { "true" } else { "false" }
        );
        self.write_indent();
        let _ = writeln!(
            self.out,
            "uint64_t aware_prng_{prop_id} = aware_pseed_{prop_id} ^ (UINT64_C({prop_id}) * UINT64_C(0x9E3779B97F4A7C15));"
        );
        self.write_indent();
        let _ = writeln!(
            self.out,
            "for (int64_t aware_piter_{prop_id} = 0LL; aware_piter_{prop_id} < {run_count}LL; ++aware_piter_{prop_id}) {{"
        );
        self.indent += 1;

        for (idx, (_, rty, c_ty)) in resolved_params.iter().enumerate() {
            if matches!(rty, Type::String) {
                self.write_indent();
                let _ = writeln!(
                    self.out,
                    "char aware_pgen_buf_{prop_id}_{idx}[AWARE_PROP_MAX_STR_LEN + 1u];"
                );
                self.write_indent();
                let _ = writeln!(
                    self.out,
                    "{c_ty} aware_pgen_{prop_id}_{idx} = aware_prop_gen_str(&aware_prng_{prop_id}, aware_piter_{prop_id}, aware_pgen_buf_{prop_id}_{idx}, AWARE_PROP_MAX_STR_LEN);"
                );
            } else {
                let gen_call = match rty {
                    Type::Int => format!("aware_prop_gen_int(&aware_prng_{prop_id}, aware_piter_{prop_id})"),
                    Type::Float => format!("aware_prop_gen_float(&aware_prng_{prop_id}, aware_piter_{prop_id})"),
                    Type::Bool => format!("aware_prop_gen_bool(&aware_prng_{prop_id})"),
                    _ => "0".to_string(),
                };
                self.write_indent();
                let _ = writeln!(self.out, "{c_ty} aware_pgen_{prop_id}_{idx} = {gen_call};");
            }
        }

        let gen_args = (0..resolved_params.len())
            .map(|i| format!("aware_pgen_{prop_id}_{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        self.write_indent();
        let _ = writeln!(self.out, "char aware_perr_{prop_id}[256];");
        self.write_indent();
        let _ = writeln!(self.out, "aware_perr_{prop_id}[0] = '\\0';");
        self.write_indent();
        let _ = writeln!(
            self.out,
            "if (!aware_prop_eval_{prop_id}({gen_args}, &aware_pctx_{prop_id}, aware_perr_{prop_id}, sizeof(aware_perr_{prop_id}))) {{"
        );
        self.indent += 1;

        // Initialize shrunk candidate tuple from original failing tuple.
        for (idx, (_, rty, c_ty)) in resolved_params.iter().enumerate() {
            if matches!(rty, Type::String) {
                self.write_indent();
                let _ = writeln!(
                    self.out,
                    "char aware_pcur_buf_{prop_id}_{idx}[AWARE_PROP_MAX_STR_LEN + 1u];"
                );
                self.write_indent();
                let _ = writeln!(
                    self.out,
                    "if (aware_pgen_{prop_id}_{idx}.len > 0u) {{ memcpy(aware_pcur_buf_{prop_id}_{idx}, aware_pgen_buf_{prop_id}_{idx}, aware_pgen_{prop_id}_{idx}.len); }}"
                );
                self.write_indent();
                let _ = writeln!(
                    self.out,
                    "aware_pcur_buf_{prop_id}_{idx}[aware_pgen_{prop_id}_{idx}.len] = '\\0';"
                );
                self.write_indent();
                let _ = writeln!(
                    self.out,
                    "{c_ty} aware_pcur_{prop_id}_{idx} = {{ .ptr = aware_pcur_buf_{prop_id}_{idx}, .len = aware_pgen_{prop_id}_{idx}.len }};"
                );
            } else {
                self.write_indent();
                let _ = writeln!(
                    self.out,
                    "{c_ty} aware_pcur_{prop_id}_{idx} = aware_pgen_{prop_id}_{idx};"
                );
            }
        }
        self.write_indent();
        let _ = writeln!(self.out, "int64_t aware_pshrinks_{prop_id} = 0LL;");
        self.write_indent();
        let _ = writeln!(self.out, "int64_t aware_pevals_{prop_id} = 0LL;");
        self.write_indent();
        let _ = writeln!(
            self.out,
            "for (int aware_pround_{prop_id} = 0; aware_pround_{prop_id} < 64 && aware_pevals_{prop_id} < 10000LL; ++aware_pround_{prop_id}) {{"
        );
        self.indent += 1;
        self.write_indent();
        let _ = writeln!(self.out, "bool aware_pimp_{prop_id} = false;");

        let cur_args_with = |replace_idx: usize, cand_expr: &str| -> String {
            (0..resolved_params.len())
                .map(|j| {
                    if j == replace_idx {
                        cand_expr.to_string()
                    } else {
                        format!("aware_pcur_{prop_id}_{j}")
                    }
                })
                .collect::<Vec<_>>()
                .join(", ")
        };

        for (idx, (_, rty, _)) in resolved_params.iter().enumerate() {
            let cur_var = format!("aware_pcur_{prop_id}_{idx}");
            let cand_var = format!("aware_pcand_{prop_id}_{idx}");
            let eval_cand = |expr: &str| -> String {
                format!(
                    "aware_prop_eval_{prop_id}({}, &aware_pctx_{prop_id}, aware_perr_{prop_id}, sizeof(aware_perr_{prop_id}))",
                    cur_args_with(idx, expr)
                )
            };
            match rty {
                Type::Bool => {
                    self.write_indent();
                    let _ = writeln!(self.out, "if ({cur_var}) {{");
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pevals_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "if (!{}) {{", eval_cand("false"));
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(self.out, "{cur_var} = false;");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pshrinks_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pimp_{prop_id} = true;");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                }
                Type::Int => {
                    self.write_indent();
                    let _ = writeln!(self.out, "if ({cur_var} != 0LL) {{");
                    self.indent += 1;
                    // Step 1: try 0 directly
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pevals_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "if (!{}) {{", eval_cand("0LL"));
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(self.out, "{cur_var} = 0LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pshrinks_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pimp_{prop_id} = true;");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("} else {\n");
                    self.indent += 1;
                    // Step 2: if negative, prefer positive with same magnitude
                    self.write_indent();
                    let _ = writeln!(self.out, "if ({cur_var} < 0LL) {{");
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(self.out, "int64_t {cand_var} = -{cur_var};");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pevals_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "if (!{}) {{", eval_cand(&cand_var));
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(self.out, "{cur_var} = {cand_var};");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pshrinks_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pimp_{prop_id} = true;");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    // Step 3: binary search toward 0
                    self.write_indent();
                    let _ = writeln!(self.out, "int64_t aware_lo_{prop_id}_{idx} = 0LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "int64_t aware_hi_{prop_id}_{idx} = {cur_var};");
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "while ((aware_hi_{prop_id}_{idx} > aware_lo_{prop_id}_{idx} ? aware_hi_{prop_id}_{idx} - aware_lo_{prop_id}_{idx} : aware_lo_{prop_id}_{idx} - aware_hi_{prop_id}_{idx}) > 1LL && aware_pevals_{prop_id} < 10000LL) {{"
                    );
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "int64_t aware_mid_{prop_id}_{idx} = aware_lo_{prop_id}_{idx} + (aware_hi_{prop_id}_{idx} - aware_lo_{prop_id}_{idx}) / 2LL;"
                    );
                    let mid_var = format!("aware_mid_{prop_id}_{idx}");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pevals_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "if (!{}) {{", eval_cand(&mid_var));
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_hi_{prop_id}_{idx} = {mid_var};");
                    self.write_indent();
                    let _ = writeln!(self.out, "{cur_var} = {mid_var};");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pshrinks_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pimp_{prop_id} = true;");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("} else {\n");
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_lo_{prop_id}_{idx} = {mid_var};");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    // Step 4: single-step nudge toward 0 for non-monotonic predicates
                    self.write_indent();
                    let _ = writeln!(self.out, "if ({cur_var} != 0LL && aware_pevals_{prop_id} < 10000LL) {{");
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "int64_t {cand_var} = {cur_var} - ({cur_var} > 0LL ? 1LL : -1LL);"
                    );
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pevals_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "if (!{}) {{", eval_cand(&cand_var));
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(self.out, "{cur_var} = {cand_var};");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pshrinks_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pimp_{prop_id} = true;");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                }
                Type::Float => {
                    self.write_indent();
                    let _ = writeln!(self.out, "if ({cur_var} != 0.0) {{");
                    self.indent += 1;
                    // Step 1: try 0.0 directly
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pevals_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "if (!{}) {{", eval_cand("0.0"));
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(self.out, "{cur_var} = 0.0;");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pshrinks_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pimp_{prop_id} = true;");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("} else {\n");
                    self.indent += 1;
                    // Step 2: if negative, try positive
                    self.write_indent();
                    let _ = writeln!(self.out, "if ({cur_var} < 0.0) {{");
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(self.out, "double {cand_var} = -{cur_var};");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pevals_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "if (!{}) {{", eval_cand(&cand_var));
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(self.out, "{cur_var} = {cand_var};");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pshrinks_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pimp_{prop_id} = true;");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    // Step 3: try truncating toward 0.0
                    self.write_indent();
                    let _ = writeln!(self.out, "{{");
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(self.out, "double {cand_var} = trunc({cur_var});");
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "if ({cand_var} != {cur_var}) {{ aware_pevals_{prop_id} += 1LL; if (!{}) {{ {cur_var} = ({cand_var} == 0.0) ? 0.0 : {cand_var}; aware_pshrinks_{prop_id} += 1LL; aware_pimp_{prop_id} = true; }} }}",
                        eval_cand(&cand_var)
                    );
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    // Step 4: binary search toward 0.0
                    self.write_indent();
                    let _ = writeln!(self.out, "double aware_flo_{prop_id}_{idx} = 0.0;");
                    self.write_indent();
                    let _ = writeln!(self.out, "double aware_fhi_{prop_id}_{idx} = {cur_var};");
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "for (int aware_fstep_{prop_id}_{idx} = 0; aware_fstep_{prop_id}_{idx} < 48 && fabs(aware_fhi_{prop_id}_{idx} - aware_flo_{prop_id}_{idx}) > 1e-6 && aware_pevals_{prop_id} < 10000LL; ++aware_fstep_{prop_id}_{idx}) {{"
                    );
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "double aware_fmid_{prop_id}_{idx} = aware_flo_{prop_id}_{idx} + (aware_fhi_{prop_id}_{idx} - aware_flo_{prop_id}_{idx}) * 0.5;"
                    );
                    let fmid_var = format!("aware_fmid_{prop_id}_{idx}");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pevals_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "if (!{}) {{", eval_cand(&fmid_var));
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_fhi_{prop_id}_{idx} = {fmid_var};");
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "{cur_var} = ({fmid_var} == 0.0) ? 0.0 : {fmid_var};"
                    );
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pshrinks_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pimp_{prop_id} = true;");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("} else {\n");
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_flo_{prop_id}_{idx} = {fmid_var};");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    // Step 5: snap to nearest clean integer if within 1e-4
                    self.write_indent();
                    let _ = writeln!(self.out, "{{");
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "double {cand_var} = ({cur_var} >= 0.0) ? floor({cur_var} + 0.5) : ceil({cur_var} - 0.5);"
                    );
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "if ({cand_var} != {cur_var} && fabs({cand_var} - {cur_var}) <= 1e-4) {{ aware_pevals_{prop_id} += 1LL; if (!{}) {{ {cur_var} = ({cand_var} == 0.0) ? 0.0 : {cand_var}; aware_pshrinks_{prop_id} += 1LL; }} }}",
                        eval_cand(&cand_var)
                    );
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                }
                Type::String => {
                    let cur_buf = format!("aware_pcur_buf_{prop_id}_{idx}");
                    let cand_buf = format!("aware_pcand_buf_{prop_id}_{idx}");
                    self.write_indent();
                    let _ = writeln!(self.out, "if ({cur_var}.len > 0u) {{");
                    self.indent += 1;
                    // Step 1: try empty string ""
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pevals_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "if (!{}) {{", eval_cand("aware_str(\"\")"));
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(self.out, "{cur_buf}[0] = '\\0';");
                    self.write_indent();
                    let _ = writeln!(self.out, "{cur_var}.len = 0u;");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pshrinks_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pimp_{prop_id} = true;");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("} else {\n");
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "char {cand_buf}[AWARE_PROP_MAX_STR_LEN + 1u];"
                    );
                    // Step 2a: halving length reduction
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "while ({cur_var}.len > 1u && aware_pevals_{prop_id} < 10000LL) {{"
                    );
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "size_t aware_shalf_{prop_id}_{idx} = {cur_var}.len / 2u;"
                    );
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "memcpy({cand_buf}, {cur_buf}, aware_shalf_{prop_id}_{idx});"
                    );
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "{cand_buf}[aware_shalf_{prop_id}_{idx}] = '\\0';"
                    );
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "AwareString {cand_var} = {{ .ptr = {cand_buf}, .len = aware_shalf_{prop_id}_{idx} }};"
                    );
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pevals_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "if (!{}) {{", eval_cand(&cand_var));
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "memcpy({cur_buf}, {cand_buf}, aware_shalf_{prop_id}_{idx} + 1u);"
                    );
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "{cur_var}.len = aware_shalf_{prop_id}_{idx};"
                    );
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pshrinks_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pimp_{prop_id} = true;");
                    self.write_indent();
                    self.out.push_str("continue;\n");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "size_t aware_srem_{prop_id}_{idx} = {cur_var}.len - aware_shalf_{prop_id}_{idx};"
                    );
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "memcpy({cand_buf}, {cur_buf} + aware_shalf_{prop_id}_{idx}, aware_srem_{prop_id}_{idx});"
                    );
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "{cand_buf}[aware_srem_{prop_id}_{idx}] = '\\0';"
                    );
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "{cand_var}.len = aware_srem_{prop_id}_{idx};"
                    );
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pevals_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "if (!{}) {{", eval_cand(&cand_var));
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "memcpy({cur_buf}, {cand_buf}, aware_srem_{prop_id}_{idx} + 1u);"
                    );
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "{cur_var}.len = aware_srem_{prop_id}_{idx};"
                    );
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pshrinks_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pimp_{prop_id} = true;");
                    self.write_indent();
                    self.out.push_str("continue;\n");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    self.write_indent();
                    self.out.push_str("break;\n");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    // Step 2b: single-character deletion
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "for (size_t aware_sk_{prop_id}_{idx} = 0u; aware_sk_{prop_id}_{idx} < {cur_var}.len && aware_pevals_{prop_id} < 10000LL; ) {{"
                    );
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "size_t aware_sn_{prop_id}_{idx} = {cur_var}.len - 1u;"
                    );
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "if (aware_sk_{prop_id}_{idx} > 0u) {{ memcpy({cand_buf}, {cur_buf}, aware_sk_{prop_id}_{idx}); }}"
                    );
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "if (aware_sn_{prop_id}_{idx} > aware_sk_{prop_id}_{idx}) {{ memcpy({cand_buf} + aware_sk_{prop_id}_{idx}, {cur_buf} + aware_sk_{prop_id}_{idx} + 1u, aware_sn_{prop_id}_{idx} - aware_sk_{prop_id}_{idx}); }}"
                    );
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "{cand_buf}[aware_sn_{prop_id}_{idx}] = '\\0';"
                    );
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "AwareString {cand_var} = {{ .ptr = {cand_buf}, .len = aware_sn_{prop_id}_{idx} }};"
                    );
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pevals_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "if (!{}) {{", eval_cand(&cand_var));
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "memcpy({cur_buf}, {cand_buf}, aware_sn_{prop_id}_{idx} + 1u);"
                    );
                    self.write_indent();
                    let _ = writeln!(self.out, "{cur_var}.len = aware_sn_{prop_id}_{idx};");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pshrinks_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pimp_{prop_id} = true;");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("} else {\n");
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_sk_{prop_id}_{idx} += 1u;");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    // Step 3: character simplification (strictly rank-decreasing)
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "for (size_t aware_sk_{prop_id}_{idx} = 0u; aware_sk_{prop_id}_{idx} < {cur_var}.len && aware_pevals_{prop_id} < 10000LL; ++aware_sk_{prop_id}_{idx}) {{"
                    );
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "static const unsigned char aware_stgt_{prop_id}_{idx}[3] = {{ (unsigned char)'a', (unsigned char)'0', (unsigned char)' ' }};"
                    );
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "memcpy({cand_buf}, {cur_buf}, {cur_var}.len + 1u);"
                    );
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "AwareString {cand_var} = {{ .ptr = {cand_buf}, .len = {cur_var}.len }};"
                    );
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "for (size_t aware_st_{prop_id}_{idx} = 0u; aware_st_{prop_id}_{idx} < 3u && aware_pevals_{prop_id} < 10000LL; ++aware_st_{prop_id}_{idx}) {{"
                    );
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "unsigned char aware_tc_{prop_id}_{idx} = aware_stgt_{prop_id}_{idx}[aware_st_{prop_id}_{idx}];"
                    );
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "if (aware_prop_char_rank(aware_tc_{prop_id}_{idx}) < aware_prop_char_rank((unsigned char){cur_buf}[aware_sk_{prop_id}_{idx}])) {{"
                    );
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "{cand_buf}[aware_sk_{prop_id}_{idx}] = (char)aware_tc_{prop_id}_{idx};"
                    );
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pevals_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "if (!{}) {{", eval_cand(&cand_var));
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "{cur_buf}[aware_sk_{prop_id}_{idx}] = (char)aware_tc_{prop_id}_{idx};"
                    );
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pshrinks_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pimp_{prop_id} = true;");
                    self.write_indent();
                    self.out.push_str("break;\n");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "{cand_buf}[aware_sk_{prop_id}_{idx}] = {cur_buf}[aware_sk_{prop_id}_{idx}];"
                    );
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    self.write_indent();
                    let _ = writeln!(self.out, "while (aware_pevals_{prop_id} < 10000LL) {{");
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "unsigned char aware_cc_{prop_id}_{idx} = (unsigned char){cur_buf}[aware_sk_{prop_id}_{idx}];"
                    );
                    self.write_indent();
                    let _ = writeln!(self.out, "unsigned char aware_nc_{prop_id}_{idx} = 0u;");
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "if ((aware_cc_{prop_id}_{idx} > (unsigned char)'a' && aware_cc_{prop_id}_{idx} <= (unsigned char)'z') || (aware_cc_{prop_id}_{idx} > (unsigned char)'0' && aware_cc_{prop_id}_{idx} <= (unsigned char)'9') || (aware_cc_{prop_id}_{idx} > (unsigned char)'A' && aware_cc_{prop_id}_{idx} <= (unsigned char)'Z')) {{"
                    );
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "aware_nc_{prop_id}_{idx} = (unsigned char)(aware_cc_{prop_id}_{idx} - 1u);"
                    );
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("} else {\n");
                    self.indent += 1;
                    self.write_indent();
                    self.out.push_str("break;\n");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "{cand_buf}[aware_sk_{prop_id}_{idx}] = (char)aware_nc_{prop_id}_{idx};"
                    );
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pevals_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "if (!{}) {{", eval_cand(&cand_var));
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "{cur_buf}[aware_sk_{prop_id}_{idx}] = (char)aware_nc_{prop_id}_{idx};"
                    );
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pshrinks_{prop_id} += 1LL;");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_pimp_{prop_id} = true;");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("} else {\n");
                    self.indent += 1;
                    self.write_indent();
                    let _ = writeln!(
                        self.out,
                        "{cand_buf}[aware_sk_{prop_id}_{idx}] = {cur_buf}[aware_sk_{prop_id}_{idx}];"
                    );
                    self.write_indent();
                    self.out.push_str("break;\n");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                    self.indent -= 1;
                    self.write_indent();
                    self.out.push_str("}\n");
                }
                _ => {}
            }
        }

        self.write_indent();
        let _ = writeln!(self.out, "if (!aware_pimp_{prop_id}) {{ break; }}");
        self.indent -= 1;
        self.write_indent();
        self.out.push_str("}\n");

        // Print deterministic failure report to stderr and exit non-zero.
        self.write_indent();
        let _ = writeln!(
            self.out,
            "fprintf(stderr, \"aware property failed at %s:%d (seed=%\" PRIu64 \", run=%\" PRId64 \"/%\" PRId64 \", shrinks=%\" PRId64 \"):\\n\", {src_file_c}, {}, aware_pseed_{prop_id}, (int64_t)(aware_piter_{prop_id} + 1LL), (int64_t){run_count}LL, aware_pshrinks_{prop_id});",
            span.line
        );
        self.write_indent();
        let _ = writeln!(
            self.out,
            "fprintf(stderr, \"  reason:   %s\\n\", aware_perr_{prop_id}[0] != '\\0' ? aware_perr_{prop_id} : \"returned false\");"
        );
        self.write_indent();
        self.out.push_str("fprintf(stderr, \"  original: \");\n");
        for (idx, (name, rty, _)) in resolved_params.iter().enumerate() {
            let sep = if idx == 0 { "" } else { ", " };
            let v = format!("aware_pgen_{prop_id}_{idx}");
            self.write_indent();
            match rty {
                Type::Int => {
                    let _ = writeln!(
                        self.out,
                        "fprintf(stderr, \"{sep}{name} = %\" PRId64, {v});"
                    );
                }
                Type::Float => {
                    let _ = writeln!(
                        self.out,
                        "fprintf(stderr, \"{sep}{name} = %.15g\", ({v} == 0.0) ? 0.0 : {v});"
                    );
                }
                Type::Bool => {
                    let _ = writeln!(
                        self.out,
                        "fprintf(stderr, \"{sep}{name} = %s\", {v} ? \"true\" : \"false\");"
                    );
                }
                Type::String => {
                    let _ = writeln!(self.out, "fprintf(stderr, \"{sep}{name} = \");");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_prop_fprint_escaped_str(stderr, {v});");
                }
                _ => {}
            }
        }
        self.write_indent();
        self.out.push_str("fprintf(stderr, \"\\n  shrunk:   \");\n");
        for (idx, (name, rty, _)) in resolved_params.iter().enumerate() {
            let sep = if idx == 0 { "" } else { ", " };
            let v = format!("aware_pcur_{prop_id}_{idx}");
            self.write_indent();
            match rty {
                Type::Int => {
                    let _ = writeln!(
                        self.out,
                        "fprintf(stderr, \"{sep}{name} = %\" PRId64, {v});"
                    );
                }
                Type::Float => {
                    let _ = writeln!(
                        self.out,
                        "fprintf(stderr, \"{sep}{name} = %.15g\", ({v} == 0.0) ? 0.0 : {v});"
                    );
                }
                Type::Bool => {
                    let _ = writeln!(
                        self.out,
                        "fprintf(stderr, \"{sep}{name} = %s\", {v} ? \"true\" : \"false\");"
                    );
                }
                Type::String => {
                    let _ = writeln!(self.out, "fprintf(stderr, \"{sep}{name} = \");");
                    self.write_indent();
                    let _ = writeln!(self.out, "aware_prop_fprint_escaped_str(stderr, {v});");
                }
                _ => {}
            }
        }
        self.write_indent();
        let _ = writeln!(
            self.out,
            "fprintf(stderr, \"\\n  replay:   awarec test --seed=%\" PRIu64 \"\\n\", aware_pseed_{prop_id});"
        );
        self.write_indent();
        self.out.push_str("fflush(stderr);\n");
        self.write_indent();
        self.out.push_str("exit(1);\n");

        self.indent -= 1;
        self.write_indent();
        self.out.push_str("}\n");

        self.indent -= 1;
        self.write_indent();
        self.out.push_str("}\n");

        self.indent -= 1;
        self.write_indent();
        self.out.push_str("}\n");
        Ok(())
    }
}

fn program_uses_parallel_for(program: &Program) -> bool {
    program.items.iter().any(|item| match item {
        Item::Fn(f) => block_uses_parallel_for(&f.body),
        _ => false,
    })
}

fn block_uses_parallel_for(block: &Block) -> bool {
    block.stmts.iter().any(stmt_uses_parallel_for)
}

fn stmt_uses_parallel_for(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::ParallelFor { .. } => true,
        Stmt::IfAlive {
            then_branch,
            else_branch,
            ..
        } => block_uses_parallel_for(then_branch) || block_uses_parallel_for(else_branch),
        Stmt::If {
            then_branch,
            else_branch,
            ..
        } => {
            block_uses_parallel_for(then_branch)
                || else_branch.as_ref().is_some_and(|eb| match eb {
                    ElseBranch::Block(b) => block_uses_parallel_for(b),
                    ElseBranch::If(nested) => stmt_uses_parallel_for(nested),
                })
        }
        Stmt::While { body, .. }
        | Stmt::ForRange { body, .. }
        | Stmt::Brief { body, .. }
        | Stmt::Loan { body, .. }
        | Stmt::Mock { body, .. }
        | Stmt::Forall { body, .. } => block_uses_parallel_for(body),
        Stmt::Match { arms, .. } => arms.iter().any(|a| block_uses_parallel_for(&a.body)),
        Stmt::TryCatch {
            try_block,
            catch_block,
            ..
        } => {
            block_uses_parallel_for(try_block)
                || catch_block.as_ref().is_some_and(block_uses_parallel_for)
        }
        Stmt::Let { .. }
        | Stmt::Assign { .. }
        | Stmt::Break { .. }
        | Stmt::Continue { .. }
        | Stmt::Return { .. }
        | Stmt::Fail { .. }
        | Stmt::Expr { .. } => false,
    }
}

fn program_uses_forall(program: &Program) -> bool {
    for item in &program.items {
        if let Item::Fn(f) = item {
            if block_uses_forall(&f.body) {
                return true;
            }
        }
    }
    false
}

fn block_uses_forall(block: &Block) -> bool {
    block.stmts.iter().any(stmt_uses_forall)
}

fn stmt_uses_forall(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Forall { .. } => true,
        Stmt::IfAlive {
            then_branch,
            else_branch,
            ..
        } => block_uses_forall(then_branch) || block_uses_forall(else_branch),
        Stmt::If {
            then_branch,
            else_branch,
            ..
        } => {
            block_uses_forall(then_branch)
                || else_branch.as_ref().is_some_and(|eb| match eb {
                    ElseBranch::Block(b) => block_uses_forall(b),
                    ElseBranch::If(nested) => stmt_uses_forall(nested),
                })
        }
        Stmt::While { body, .. }
        | Stmt::ForRange { body, .. }
        | Stmt::ParallelFor { body, .. }
        | Stmt::Brief { body, .. }
        | Stmt::Loan { body, .. }
        | Stmt::Mock { body, .. } => block_uses_forall(body),
        Stmt::Match { arms, .. } => arms.iter().any(|a| block_uses_forall(&a.body)),
        Stmt::TryCatch {
            try_block,
            catch_block,
            ..
        } => {
            block_uses_forall(try_block)
                || catch_block.as_ref().is_some_and(block_uses_forall)
        }
        Stmt::Let { .. }
        | Stmt::Assign { .. }
        | Stmt::Break { .. }
        | Stmt::Continue { .. }
        | Stmt::Return { .. }
        | Stmt::Fail { .. }
        | Stmt::Expr { .. } => false,
    }
}

fn collect_forall_captures(
    body: &Block,
    excluded_params: &HashSet<String>,
    visible_outer: &HashSet<String>,
    fn_param_modes: &HashMap<String, Vec<ParamMode>>,
) -> (Vec<String>, HashSet<String>) {
    let mut inner_scopes: Vec<HashSet<String>> = vec![excluded_params.clone()];
    let mut captured_set: HashSet<String> = HashSet::new();
    let mut mutated: HashSet<String> = HashSet::new();
    collect_par_captures_block(
        body,
        visible_outer,
        fn_param_modes,
        &mut inner_scopes,
        &mut captured_set,
        &mut mutated,
    );
    let mut captured: Vec<String> = captured_set.into_iter().collect();
    captured.sort();
    (captured, mutated)
}

fn collect_parallel_captures(
    body: &Block,
    loop_var: &str,
    visible_outer: &HashSet<String>,
    fn_param_modes: &HashMap<String, Vec<ParamMode>>,
) -> (Vec<String>, HashSet<String>) {
    let mut inner_scopes: Vec<HashSet<String>> = vec![HashSet::from([loop_var.to_string()])];
    let mut captured_set: HashSet<String> = HashSet::new();
    let mut mutated: HashSet<String> = HashSet::new();
    collect_par_captures_block(
        body,
        visible_outer,
        fn_param_modes,
        &mut inner_scopes,
        &mut captured_set,
        &mut mutated,
    );
    let mut captured: Vec<String> = captured_set.into_iter().collect();
    captured.sort();
    (captured, mutated)
}

fn expr_root_ident(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Ident(name, _) => Some(name.as_str()),
        Expr::FieldAccess { object, .. } | Expr::Index { object, .. } => expr_root_ident(object),
        _ => None,
    }
}

fn is_captured_outer(
    name: &str,
    visible_outer: &HashSet<String>,
    inner_scopes: &[HashSet<String>],
) -> bool {
    visible_outer.contains(name) && !inner_scopes.iter().any(|s| s.contains(name))
}

fn collect_par_captures_block(
    block: &Block,
    visible_outer: &HashSet<String>,
    fn_param_modes: &HashMap<String, Vec<ParamMode>>,
    inner_scopes: &mut Vec<HashSet<String>>,
    captured: &mut HashSet<String>,
    mutated: &mut HashSet<String>,
) {
    inner_scopes.push(HashSet::new());
    for stmt in &block.stmts {
        collect_par_captures_stmt(
            stmt,
            visible_outer,
            fn_param_modes,
            inner_scopes,
            captured,
            mutated,
        );
    }
    inner_scopes.pop();
}

fn collect_par_captures_stmt(
    stmt: &Stmt,
    visible_outer: &HashSet<String>,
    fn_param_modes: &HashMap<String, Vec<ParamMode>>,
    inner_scopes: &mut Vec<HashSet<String>>,
    captured: &mut HashSet<String>,
    mutated: &mut HashSet<String>,
) {
    match stmt {
        Stmt::Let { name, value, .. } => {
            collect_par_captures_expr(
                value,
                visible_outer,
                fn_param_modes,
                inner_scopes,
                captured,
                mutated,
            );
            if let Some(top) = inner_scopes.last_mut() {
                top.insert(name.clone());
            }
        }
        Stmt::Assign { target, value, .. } => {
            if let Some(root) = expr_root_ident(target) {
                if is_captured_outer(root, visible_outer, inner_scopes) {
                    captured.insert(root.to_string());
                    mutated.insert(root.to_string());
                }
            }
            collect_par_captures_expr(
                target,
                visible_outer,
                fn_param_modes,
                inner_scopes,
                captured,
                mutated,
            );
            collect_par_captures_expr(
                value,
                visible_outer,
                fn_param_modes,
                inner_scopes,
                captured,
                mutated,
            );
        }
        Stmt::If {
            condition,
            then_branch,
            else_branch,
            ..
        } => {
            collect_par_captures_expr(
                condition,
                visible_outer,
                fn_param_modes,
                inner_scopes,
                captured,
                mutated,
            );
            collect_par_captures_block(
                then_branch,
                visible_outer,
                fn_param_modes,
                inner_scopes,
                captured,
                mutated,
            );
            if let Some(eb) = else_branch {
                match eb {
                    ElseBranch::Block(b) => collect_par_captures_block(
                        b,
                        visible_outer,
                        fn_param_modes,
                        inner_scopes,
                        captured,
                        mutated,
                    ),
                    ElseBranch::If(nested) => collect_par_captures_stmt(
                        nested,
                        visible_outer,
                        fn_param_modes,
                        inner_scopes,
                        captured,
                        mutated,
                    ),
                }
            }
        }
        Stmt::While {
            condition, body, ..
        } => {
            collect_par_captures_expr(
                condition,
                visible_outer,
                fn_param_modes,
                inner_scopes,
                captured,
                mutated,
            );
            collect_par_captures_block(
                body,
                visible_outer,
                fn_param_modes,
                inner_scopes,
                captured,
                mutated,
            );
        }
        Stmt::ForRange {
            var,
            start,
            end,
            body,
            ..
        } => {
            collect_par_captures_expr(
                start,
                visible_outer,
                fn_param_modes,
                inner_scopes,
                captured,
                mutated,
            );
            collect_par_captures_expr(
                end,
                visible_outer,
                fn_param_modes,
                inner_scopes,
                captured,
                mutated,
            );
            if var == "_" {
                inner_scopes.push(HashSet::new());
            } else {
                inner_scopes.push(HashSet::from([var.clone()]));
            }
            for s in &body.stmts {
                collect_par_captures_stmt(
                    s,
                    visible_outer,
                    fn_param_modes,
                    inner_scopes,
                    captured,
                    mutated,
                );
            }
            inner_scopes.pop();
        }
        Stmt::Match {
            scrutinee, arms, ..
        } => {
            collect_par_captures_expr(
                scrutinee,
                visible_outer,
                fn_param_modes,
                inner_scopes,
                captured,
                mutated,
            );
            for arm in arms {
                let mut sc = HashSet::new();
                if let Some(b) = &arm.binding {
                    sc.insert(b.clone());
                }
                inner_scopes.push(sc);
                for s in &arm.body.stmts {
                    collect_par_captures_stmt(
                        s,
                        visible_outer,
                        fn_param_modes,
                        inner_scopes,
                        captured,
                        mutated,
                    );
                }
                inner_scopes.pop();
            }
        }
        Stmt::Expr { expr, .. } => {
            collect_par_captures_expr(
                expr,
                visible_outer,
                fn_param_modes,
                inner_scopes,
                captured,
                mutated,
            );
        }
        Stmt::Return { value, .. } => {
            if let Some(e) = value {
                collect_par_captures_expr(
                    e,
                    visible_outer,
                    fn_param_modes,
                    inner_scopes,
                    captured,
                    mutated,
                );
            }
        }
        Stmt::Fail { message, .. } => {
            if let Some(e) = message {
                collect_par_captures_expr(
                    e,
                    visible_outer,
                    fn_param_modes,
                    inner_scopes,
                    captured,
                    mutated,
                );
            }
        }
        Stmt::IfAlive {
            target,
            then_branch,
            else_branch,
            ..
        } => {
            collect_par_captures_expr(
                target,
                visible_outer,
                fn_param_modes,
                inner_scopes,
                captured,
                mutated,
            );
            collect_par_captures_block(
                then_branch,
                visible_outer,
                fn_param_modes,
                inner_scopes,
                captured,
                mutated,
            );
            collect_par_captures_block(
                else_branch,
                visible_outer,
                fn_param_modes,
                inner_scopes,
                captured,
                mutated,
            );
        }
        Stmt::TryCatch {
            try_block,
            catch_binding,
            catch_block,
            ..
        } => {
            collect_par_captures_block(
                try_block,
                visible_outer,
                fn_param_modes,
                inner_scopes,
                captured,
                mutated,
            );
            if let Some(cb) = catch_block {
                let mut sc = HashSet::new();
                if let Some(b) = catch_binding {
                    sc.insert(b.clone());
                }
                inner_scopes.push(sc);
                for s in &cb.stmts {
                    collect_par_captures_stmt(
                        s,
                        visible_outer,
                        fn_param_modes,
                        inner_scopes,
                        captured,
                        mutated,
                    );
                }
                inner_scopes.pop();
            }
        }
        Stmt::Brief { body, .. } | Stmt::Loan { body, .. } | Stmt::Mock { body, .. } => {
            collect_par_captures_block(
                body,
                visible_outer,
                fn_param_modes,
                inner_scopes,
                captured,
                mutated,
            );
        }
        Stmt::Forall { params, body, .. } => {
            let sc: HashSet<String> = params.iter().map(|p| p.name.clone()).collect();
            inner_scopes.push(sc);
            for s in &body.stmts {
                collect_par_captures_stmt(
                    s,
                    visible_outer,
                    fn_param_modes,
                    inner_scopes,
                    captured,
                    mutated,
                );
            }
            inner_scopes.pop();
        }
        Stmt::ParallelFor {
            var,
            start,
            end,
            body,
            ..
        } => {
            collect_par_captures_expr(
                start,
                visible_outer,
                fn_param_modes,
                inner_scopes,
                captured,
                mutated,
            );
            collect_par_captures_expr(
                end,
                visible_outer,
                fn_param_modes,
                inner_scopes,
                captured,
                mutated,
            );
            if var == "_" {
                inner_scopes.push(HashSet::new());
            } else {
                inner_scopes.push(HashSet::from([var.clone()]));
            }
            for s in &body.stmts {
                collect_par_captures_stmt(
                    s,
                    visible_outer,
                    fn_param_modes,
                    inner_scopes,
                    captured,
                    mutated,
                );
            }
            inner_scopes.pop();
        }
        Stmt::Break { .. } | Stmt::Continue { .. } => {}
    }
}

fn collect_par_captures_expr(
    expr: &Expr,
    visible_outer: &HashSet<String>,
    fn_param_modes: &HashMap<String, Vec<ParamMode>>,
    inner_scopes: &[HashSet<String>],
    captured: &mut HashSet<String>,
    mutated: &mut HashSet<String>,
) {
    match expr {
        Expr::Ident(name, _) => {
            if is_captured_outer(name, visible_outer, inner_scopes) {
                captured.insert(name.clone());
            }
        }
        Expr::ArrayLit { elements, .. } => {
            for e in elements {
                collect_par_captures_expr(
                    e,
                    visible_outer,
                    fn_param_modes,
                    inner_scopes,
                    captured,
                    mutated,
                );
            }
        }
        Expr::ArrayRepeat { value, .. }
        | Expr::StrFrom { value, .. }
        | Expr::Unary { operand: value, .. }
        | Expr::Cast { expr: value, .. }
        | Expr::Alive { target: value, .. }
        | Expr::FieldAccess { object: value, .. } => {
            collect_par_captures_expr(
                value,
                visible_outer,
                fn_param_modes,
                inner_scopes,
                captured,
                mutated,
            );
        }
        Expr::Binary { left, right, .. } => {
            collect_par_captures_expr(
                left,
                visible_outer,
                fn_param_modes,
                inner_scopes,
                captured,
                mutated,
            );
            collect_par_captures_expr(
                right,
                visible_outer,
                fn_param_modes,
                inner_scopes,
                captured,
                mutated,
            );
        }
        Expr::Index { object, index, .. } => {
            collect_par_captures_expr(
                object,
                visible_outer,
                fn_param_modes,
                inner_scopes,
                captured,
                mutated,
            );
            collect_par_captures_expr(
                index,
                visible_outer,
                fn_param_modes,
                inner_scopes,
                captured,
                mutated,
            );
        }
        Expr::StructLit { fields, .. } => {
            for (_, e, _) in fields {
                collect_par_captures_expr(
                    e,
                    visible_outer,
                    fn_param_modes,
                    inner_scopes,
                    captured,
                    mutated,
                );
            }
        }
        Expr::Call { callee, args, .. } => {
            if let Expr::Ident(fn_name, _) = callee.as_ref() {
                if let Some(modes) = fn_param_modes.get(fn_name) {
                    for (mode, arg) in modes.iter().zip(args.iter()) {
                        if *mode == ParamMode::InOut {
                            if let Some(root) = expr_root_ident(arg) {
                                if is_captured_outer(root, visible_outer, inner_scopes) {
                                    captured.insert(root.to_string());
                                    mutated.insert(root.to_string());
                                }
                            }
                        }
                    }
                }
            } else if let Expr::FieldAccess { object, field, .. } = callee.as_ref() {
                if field == "copy" {
                    if let Some(root) = expr_root_ident(object) {
                        if is_captured_outer(root, visible_outer, inner_scopes) {
                            captured.insert(root.to_string());
                            mutated.insert(root.to_string());
                        }
                    }
                }
                collect_par_captures_expr(
                    object,
                    visible_outer,
                    fn_param_modes,
                    inner_scopes,
                    captured,
                    mutated,
                );
            }
            for a in args {
                collect_par_captures_expr(
                    a,
                    visible_outer,
                    fn_param_modes,
                    inner_scopes,
                    captured,
                    mutated,
                );
            }
        }
        _ => {}
    }
}

fn collect_mocked_bridges_in_program(program: &Program) -> HashSet<String> {
    let mut out = BTreeSet::new();
    for item in &program.items {
        if let Item::Fn(f) = item {
            collect_mocked_bridges_in_block(&f.body, &mut out);
        }
    }
    out.into_iter().collect()
}

fn collect_mocked_bridges_in_block(block: &Block, out: &mut BTreeSet<String>) {
    for stmt in &block.stmts {
        collect_mocked_bridges_in_stmt(stmt, out);
    }
}

fn collect_mocked_bridges_in_stmt(stmt: &Stmt, out: &mut BTreeSet<String>) {
    match stmt {
        Stmt::Mock { bindings, body, .. } => {
            for b in bindings {
                out.insert(b.bridge_fn.clone());
            }
            collect_mocked_bridges_in_block(body, out);
        }
        Stmt::IfAlive {
            then_branch,
            else_branch,
            ..
        } => {
            collect_mocked_bridges_in_block(then_branch, out);
            collect_mocked_bridges_in_block(else_branch, out);
        }
        Stmt::If {
            then_branch,
            else_branch,
            ..
        } => {
            collect_mocked_bridges_in_block(then_branch, out);
            if let Some(eb) = else_branch {
                match eb {
                    ElseBranch::Block(b) => collect_mocked_bridges_in_block(b, out),
                    ElseBranch::If(nested) => collect_mocked_bridges_in_stmt(nested, out),
                }
            }
        }
        Stmt::While { body, .. }
        | Stmt::ForRange { body, .. }
        | Stmt::ParallelFor { body, .. }
        | Stmt::Brief { body, .. }
        | Stmt::Loan { body, .. }
        | Stmt::Forall { body, .. } => collect_mocked_bridges_in_block(body, out),
        Stmt::Match { arms, .. } => {
            for arm in arms {
                collect_mocked_bridges_in_block(&arm.body, out);
            }
        }
        Stmt::TryCatch {
            try_block,
            catch_block,
            ..
        } => {
            collect_mocked_bridges_in_block(try_block, out);
            if let Some(cb) = catch_block {
                collect_mocked_bridges_in_block(cb, out);
            }
        }
        Stmt::Let { .. }
        | Stmt::Assign { .. }
        | Stmt::Return { .. }
        | Stmt::Break { .. }
        | Stmt::Continue { .. }
        | Stmt::Fail { .. }
        | Stmt::Expr { .. } => {}
    }
}

fn block_has_fail_stmt(block: &Block) -> bool {
    block.stmts.iter().any(stmt_has_fail_stmt)
}

fn stmt_has_fail_stmt(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Fail { .. } => true,
        Stmt::IfAlive {
            then_branch,
            else_branch,
            ..
        } => block_has_fail_stmt(then_branch) || block_has_fail_stmt(else_branch),
        Stmt::If {
            then_branch,
            else_branch,
            ..
        } => {
            block_has_fail_stmt(then_branch)
                || else_branch.as_ref().is_some_and(|eb| match eb {
                    ElseBranch::Block(b) => block_has_fail_stmt(b),
                    ElseBranch::If(nested) => stmt_has_fail_stmt(nested),
                })
        }
        Stmt::While { body, .. }
        | Stmt::ForRange { body, .. }
        | Stmt::ParallelFor { body, .. } => block_has_fail_stmt(body),
        Stmt::Match { arms, .. } => arms.iter().any(|a| block_has_fail_stmt(&a.body)),
        Stmt::TryCatch {
            try_block,
            catch_block,
            ..
        } => {
            block_has_fail_stmt(try_block)
                || catch_block.as_ref().is_some_and(block_has_fail_stmt)
        }
        Stmt::Brief { body, .. }
        | Stmt::Loan { body, .. }
        | Stmt::Mock { body, .. }
        | Stmt::Forall { body, .. } => block_has_fail_stmt(body),
        Stmt::Expr { expr, .. } => expr_has_assert_call(expr),
        Stmt::Let { .. }
        | Stmt::Assign { .. }
        | Stmt::Break { .. }
        | Stmt::Continue { .. }
        | Stmt::Return { .. } => false,
    }
}

fn expr_has_assert_call(expr: &Expr) -> bool {
    match expr {
        Expr::Call { callee, args, .. } => {
            if let Expr::Ident(name, _) = callee.as_ref() {
                if name == "assert" {
                    return true;
                }
            }
            expr_has_assert_call(callee) || args.iter().any(expr_has_assert_call)
        }
        _ => false,
    }
}

fn const_int_literal_value(expr: &Expr) -> Option<i64> {
    match expr {
        Expr::IntLit(v, _) => Some(*v),
        Expr::Unary {
            op: UnaryOp::Neg,
            operand,
            ..
        } => match operand.as_ref() {
            Expr::IntLit(v, _) => v.checked_neg(),
            _ => None,
        },
        _ => None,
    }
}

fn resolve_array_len_map(len: &ArrayLen, const_int_values: &HashMap<String, i64>) -> usize {
    match len {
        ArrayLen::Lit(n) => (*n).max(1),
        ArrayLen::Const(name) => const_int_values
            .get(name)
            .copied()
            .filter(|&v| v > 0)
            .unwrap_or(1) as usize,
    }
}

fn c_type_suffix(ty: &Type, const_int_values: &HashMap<String, i64>) -> String {
    match ty {
        Type::Int => "Int".to_string(),
        Type::Float => "Float".to_string(),
        Type::Bool => "Bool".to_string(),
        Type::String => "String".to_string(),
        Type::FixedStr(len) => format!("Str_{}", resolve_array_len_map(len, const_int_values)),
        Type::Void => "Void".to_string(),
        Type::Named(name) => name.clone(),
        Type::List(inner) => format!("List_{}", c_type_suffix(inner, const_int_values)),
        Type::Array(inner, len) => format!(
            "Arr_{}_{}",
            c_type_suffix(inner, const_int_values),
            resolve_array_len_map(len, const_int_values)
        ),
        Type::Slice(inner) => format!("Slice_{}", c_type_suffix(inner, const_int_values)),
    }
}

fn register_list_type(
    ty: &Type,
    const_int_values: &HashMap<String, i64>,
    seen: &mut HashSet<String>,
    out: &mut Vec<Type>,
) {
    match ty {
        Type::List(inner) => {
            register_list_type(inner, const_int_values, seen, out);
            let suffix = c_type_suffix(inner, const_int_values);
            if seen.insert(suffix) {
                out.push((**inner).clone());
            }
        }
        Type::Array(inner, _) | Type::Slice(inner) => {
            register_list_type(inner, const_int_values, seen, out);
        }
        _ => {}
    }
}

fn collect_list_types_in_program(
    program: &Program,
    const_int_values: &HashMap<String, i64>,
    seen: &mut HashSet<String>,
    out: &mut Vec<Type>,
) {
    for item in &program.items {
        match item {
            Item::Import(_) | Item::Const(_) => {}
            Item::Component(c) | Item::LeaseComponent(c) => {
                for f in &c.fields {
                    register_list_type(&f.ty, const_int_values, seen, out);
                }
            }
            Item::Struct(s) => {
                for f in &s.fields {
                    register_list_type(&f.ty, const_int_values, seen, out);
                }
            }
            Item::Enum(e) => {
                for v in &e.variants {
                    if let Some(pty) = &v.payload {
                        register_list_type(pty, const_int_values, seen, out);
                    }
                }
            }
            Item::ExternFn(e) => {
                for p in &e.params {
                    register_list_type(&p.ty, const_int_values, seen, out);
                }
                register_list_type(&e.return_type, const_int_values, seen, out);
            }
            Item::Fn(f) => {
                for p in &f.params {
                    register_list_type(&p.ty, const_int_values, seen, out);
                }
                register_list_type(&f.return_type, const_int_values, seen, out);
                collect_list_types_in_block(&f.body, const_int_values, seen, out);
            }
        }
    }
}

fn collect_list_types_in_block(
    block: &Block,
    const_int_values: &HashMap<String, i64>,
    seen: &mut HashSet<String>,
    out: &mut Vec<Type>,
) {
    for stmt in &block.stmts {
        collect_list_types_in_stmt(stmt, const_int_values, seen, out);
    }
}

fn collect_list_types_in_stmt(
    stmt: &Stmt,
    const_int_values: &HashMap<String, i64>,
    seen: &mut HashSet<String>,
    out: &mut Vec<Type>,
) {
    match stmt {
        Stmt::Let { ty, value, .. } => {
            if let Some(t) = ty {
                register_list_type(t, const_int_values, seen, out);
            }
            collect_list_types_in_expr(value, const_int_values, seen, out);
        }
        Stmt::Assign { target, value, .. } => {
            collect_list_types_in_expr(target, const_int_values, seen, out);
            collect_list_types_in_expr(value, const_int_values, seen, out);
        }
        Stmt::IfAlive {
            target,
            then_branch,
            else_branch,
            ..
        } => {
            collect_list_types_in_expr(target, const_int_values, seen, out);
            collect_list_types_in_block(then_branch, const_int_values, seen, out);
            collect_list_types_in_block(else_branch, const_int_values, seen, out);
        }
        Stmt::If {
            condition,
            then_branch,
            else_branch,
            ..
        } => {
            collect_list_types_in_expr(condition, const_int_values, seen, out);
            collect_list_types_in_block(then_branch, const_int_values, seen, out);
            if let Some(eb) = else_branch {
                match eb {
                    ElseBranch::Block(b) => {
                        collect_list_types_in_block(b, const_int_values, seen, out)
                    }
                    ElseBranch::If(nested) => {
                        collect_list_types_in_stmt(nested, const_int_values, seen, out)
                    }
                }
            }
        }
        Stmt::While {
            condition, body, ..
        } => {
            collect_list_types_in_expr(condition, const_int_values, seen, out);
            collect_list_types_in_block(body, const_int_values, seen, out);
        }
        Stmt::ForRange {
            start, end, body, ..
        }
        | Stmt::ParallelFor {
            start, end, body, ..
        } => {
            collect_list_types_in_expr(start, const_int_values, seen, out);
            collect_list_types_in_expr(end, const_int_values, seen, out);
            collect_list_types_in_block(body, const_int_values, seen, out);
        }
        Stmt::Match {
            scrutinee, arms, ..
        } => {
            collect_list_types_in_expr(scrutinee, const_int_values, seen, out);
            for arm in arms {
                collect_list_types_in_block(&arm.body, const_int_values, seen, out);
            }
        }
        Stmt::TryCatch {
            try_block,
            catch_block,
            ..
        } => {
            collect_list_types_in_block(try_block, const_int_values, seen, out);
            if let Some(cb) = catch_block {
                collect_list_types_in_block(cb, const_int_values, seen, out);
            }
        }
        Stmt::Brief { body, .. }
        | Stmt::Loan { body, .. }
        | Stmt::Mock { body, .. }
        | Stmt::Forall { body, .. } => {
            collect_list_types_in_block(body, const_int_values, seen, out)
        }
        Stmt::Return { value, .. } => {
            if let Some(e) = value {
                collect_list_types_in_expr(e, const_int_values, seen, out);
            }
        }
        Stmt::Break { .. } | Stmt::Continue { .. } => {}
        Stmt::Fail { message, .. } => {
            if let Some(e) = message {
                collect_list_types_in_expr(e, const_int_values, seen, out);
            }
        }
        Stmt::Expr { expr, .. } => collect_list_types_in_expr(expr, const_int_values, seen, out),
    }
}

fn collect_list_types_in_expr(
    expr: &Expr,
    const_int_values: &HashMap<String, i64>,
    seen: &mut HashSet<String>,
    out: &mut Vec<Type>,
) {
    match expr {
        Expr::ListNew {
            elem_ty: Some(t), ..
        } => {
            register_list_type(&Type::List(Box::new(t.clone())), const_int_values, seen, out);
        }
        Expr::ArrayLit { elements, .. } => {
            for e in elements {
                collect_list_types_in_expr(e, const_int_values, seen, out);
            }
        }
        Expr::ArrayRepeat { value, .. } | Expr::StrFrom { value, .. } => {
            collect_list_types_in_expr(value, const_int_values, seen, out);
        }
        Expr::Unary { operand, .. }
        | Expr::Cast { expr: operand, .. }
        | Expr::Alive { target: operand, .. } => {
            collect_list_types_in_expr(operand, const_int_values, seen, out);
        }
        Expr::Binary { left, right, .. } => {
            collect_list_types_in_expr(left, const_int_values, seen, out);
            collect_list_types_in_expr(right, const_int_values, seen, out);
        }
        Expr::Call { callee, args, .. } => {
            if let Expr::Ident(name, _) = callee.as_ref() {
                if name == "file_read_bytes" {
                    register_list_type(
                        &Type::List(Box::new(Type::Int)),
                        const_int_values,
                        seen,
                        out,
                    );
                }
            }
            collect_list_types_in_expr(callee, const_int_values, seen, out);
            for arg in args {
                collect_list_types_in_expr(arg, const_int_values, seen, out);
            }
        }
        Expr::FieldAccess { object, .. } => {
            collect_list_types_in_expr(object, const_int_values, seen, out)
        }
        Expr::Index { object, index, .. } => {
            collect_list_types_in_expr(object, const_int_values, seen, out);
            collect_list_types_in_expr(index, const_int_values, seen, out);
        }
        Expr::StructLit { fields, .. } => {
            for (_, val, _) in fields {
                collect_list_types_in_expr(val, const_int_values, seen, out);
            }
        }
        Expr::IntLit(_, _)
        | Expr::FloatLit(_, _)
        | Expr::BoolLit(_, _)
        | Expr::StringLit(_, _)
        | Expr::Ident(_, _)
        | Expr::Path { .. }
        | Expr::ListNew { elem_ty: None, .. } => {}
    }
}

fn expr_target_label(expr: &Expr) -> String {
    match expr {
        Expr::Ident(name, _) => name.clone(),
        Expr::FieldAccess { object, field, .. } => {
            format!("{}.{field}", expr_target_label(object))
        }
        Expr::Index { object, .. } => format!("{}[...]", expr_target_label(object)),
        _ => "Str".to_string(),
    }
}

fn stmt_span(stmt: &Stmt) -> crate::lexer::Span {
    match stmt {
        Stmt::Let { span, .. }
        | Stmt::Assign { span, .. }
        | Stmt::IfAlive { span, .. }
        | Stmt::If { span, .. }
        | Stmt::While { span, .. }
        | Stmt::ForRange { span, .. }
        | Stmt::ParallelFor { span, .. }
        | Stmt::Break { span }
        | Stmt::Continue { span }
        | Stmt::Match { span, .. }
        | Stmt::TryCatch { span, .. }
        | Stmt::Brief { span, .. }
        | Stmt::Loan { span, .. }
        | Stmt::Mock { span, .. }
        | Stmt::Forall { span, .. }
        | Stmt::Return { span, .. }
        | Stmt::Fail { span, .. }
        | Stmt::Expr { span, .. } => *span,
    }
}

fn escape_c_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            c if c.is_ascii_control() => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

/// Computes the default output binary path for `<file.aware>` and `target`
/// (e.g. `test.aware` -> `test` on Linux, `test.exe` on Windows).
pub fn default_output_path(input: &Path, target: TargetPlatform) -> PathBuf {
    let stem = input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("a.out");
    target.normalize_output_path(PathBuf::from(stem))
}

// ============================================================================
// Stage 4 Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::{audit_in_memory, sha256_hex, BridgeLock};
    use crate::lexer::Lexer;
    use crate::parser::Parser;

    fn parse(src: &str) -> Program {
        let tokens = Lexer::new(src).tokenize().expect("lex should succeed");
        Parser::new(tokens)
            .parse_program()
            .expect("parse should succeed")
    }

    fn bridge_fixture() -> (BridgeLock, Vec<(String, Program)>) {
        let bridge_src = r#"
            extern fn aware_rt_log(tag: String, code: Int) -> Int;

            fn os_log(tag: String, code: Int) -> Int {
                let rc: Int = aware_rt_log(tag, code);
                return rc;
            }
        "#;
        let hash = sha256_hex(bridge_src.as_bytes());
        let lock_text = format!(
            "file os_bridge/io.aware sha256={hash}\nexport os_log from os_bridge/io.aware r=[] w=[OsConsole]\n"
        );
        let lock = BridgeLock::parse(&lock_text).unwrap();
        (lock, vec![("os_bridge/io.aware".to_string(), parse(bridge_src))])
    }

    #[test]
    fn emits_packed_soa_timing_wheel_and_setjmp_frames() {
        let (lock, bridge_mods) = bridge_fixture();
        let src = r#"
            comp Position {
                x: Float,
                y: Float,
            }

            comp Health {
                hp: Int,
            }

            lease comp Projectile {
                vx: Float,
                damage: Int,
            }

            fn main() -> Int r [Position, Health, Projectile] w [Position, Health, Projectile, OsConsole] {
                Position[0].x = 1.5;
                Position[0].y = 2.5;
                let p: Projectile = Projectile.spawn(2);
                if alive(p) {
                    p.vx = 10.0;
                    p.damage = 25;
                    Position[0].x = Position[0].x + p.vx;
                    if Position[0].y > 0.0 {
                        os_log("live", p.damage);
                    }
                } else {
                    os_log("expired", 0);
                }

                try rollback (Health) {
                    Health[0].hp = Health[0].hp - 50;
                    if Health[0].hp < 0 {
                        fail "underflow";
                    }
                }

                let rc: Int = os_log("hp", Health[0].hp);
                if Position[0].x > 0.0 {
                    return rc;
                }
                return 1;
            }
        "#;

        let prog = parse(src);
        audit_in_memory("game/test.aware", &prog, Some(&lock), &bridge_mods)
            .expect("Stage 3 audit should pass");

        let c_code = generate_c(&prog, &bridge_mods, TargetPlatform::LinuxX86_64)
            .expect("Stage 4 codegen should succeed");

        // 1. Packed SoA arrays
        assert!(c_code.contains("typedef struct {\n    size_t count;\n    size_t capacity;\n    double f_x[AWARE_SOA_CAPACITY];\n    double f_y[AWARE_SOA_CAPACITY];\n} AwareSoA_Position;"));
        assert!(c_code.contains("aware_soa_Position.f_x[(size_t)(0LL)]"));

        // 2. Timing-wheel generational lease handle + aware_alive
        assert!(c_code.contains("uint32_t slot;\n    uint32_t gen;\n} AwareLeaseHandle_Projectile;"));
        assert!(c_code.contains("aware_lease_spawn_Projectile(2LL)"));
        assert!(c_code.contains("if (aware_alive(aware_v_p))"));

        // 3. Component-scoped setjmp/longjmp frame
        assert!(c_code.contains("AwareTryFrame aware_try_frame_0;"));
        assert!(c_code.contains("if (setjmp(aware_try_frame_0.env) == 0)"));
        assert!(c_code.contains("aware_fail(aware_str(\"underflow\"))"));

        // 4. OS bridge glue
        assert!(c_code.contains("static inline int64_t aware_rt_log(AwareString tag, int64_t code)"));
        assert!(c_code.contains("aware_fn_os_log("));
    }

    #[test]
    fn compiles_and_executes_native_binary_with_live_and_expired_lease() {
        let (lock, bridge_mods) = bridge_fixture();
        let src = r#"
            comp Health {
                hp: Int,
            }

            lease comp Projectile {
                damage: Int,
            }

            fn check_bullet(b: Projectile) -> Int r [Projectile] w [OsConsole] {
                if alive(b) {
                    os_log("bullet_live", b.damage);
                    return b.damage;
                } else {
                    os_log("bullet_expired", 0);
                    return 0;
                }
            }

            fn main() -> Int r [Health, Projectile] w [Health, Projectile, OsConsole] {
                Health[0].hp = 20;
                let b: Projectile = Projectile.spawn(2);
                if alive(b) {
                    b.damage = 35;
                } else {
                    os_log("spawn_failed", 1);
                }

                let dmg1: Int = check_bullet(b);

                try clamp (Health) {
                    Health[0].hp = Health[0].hp - dmg1;
                }
                os_log("hp_after_recovery", Health[0].hp);

                Projectile.tick();
                Projectile.tick();

                let dmg2: Int = check_bullet(b);
                return dmg2;
            }
        "#;

        let prog = parse(src);
        audit_in_memory("game/e2e.aware", &prog, Some(&lock), &bridge_mods)
            .expect("Stage 3 audit should pass");

        let c_code = generate_c(&prog, &bridge_mods, TargetPlatform::LinuxX86_64)
            .expect("Stage 4 codegen should succeed");

        let bin_path = env::temp_dir().join(format!("awarec_e2e_test_{}", process::id()));
        compile_c_to_binary(&c_code, &bin_path, None, TargetPlatform::LinuxX86_64)
            .expect("C compilation should succeed");

        let run_out = Command::new(&bin_path)
            .output()
            .expect("compiled binary should execute");
        let _ = fs::remove_file(&bin_path);

        assert!(
            run_out.status.success(),
            "expected exit code 0, got: {:?}",
            run_out.status
        );
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        assert!(
            stdout.contains("[aware] bullet_live: 35"),
            "missing live lease output:\n{stdout}"
        );
        assert!(
            stdout.contains("[aware] hp_after_recovery: 0"),
            "missing try/catch recovery output:\n{stdout}"
        );
        assert!(
            stdout.contains("[aware] bullet_expired: 0"),
            "missing expired timing-wheel output:\n{stdout}"
        );
    }

    #[test]
    fn emits_portable_windows_c11_and_normalizes_exe_output() {
        let (lock, bridge_mods) = bridge_fixture();
        let src = r#"
            comp Counter {
                val: Int,
            }

            fn main() -> Int r [Counter] w [Counter, OsConsole] {
                Counter[0].val = 7;
                let rc: Int = os_log("win_counter", Counter[0].val);
                return rc;
            }
        "#;

        let prog = parse(src);
        audit_in_memory("game/win.aware", &prog, Some(&lock), &bridge_mods)
            .expect("Stage 3 audit should pass");

        let c_code = generate_c(&prog, &bridge_mods, TargetPlatform::WindowsX86_64)
            .expect("Windows C11 codegen should succeed");

        assert!(c_code.contains("Target: x86_64 Windows"));
        assert!(c_code.contains("#ifdef _WIN32"));
        assert!(c_code.contains("#include <windows.h>"));
        assert!(c_code.contains("#include <errno.h>"));
        assert!(c_code.contains("#include <inttypes.h>"));
        assert!(c_code.contains("PRId64"));
        assert!(c_code.contains("SetConsoleOutputCP(CP_UTF8);"));
        // Zero Linux-only headers may appear in generated C
        assert!(!c_code.contains("<unistd.h>"));
        assert!(!c_code.contains("<sys/"));
        assert!(!c_code.contains("<linux/"));

        // Verify `.exe` output normalization for Windows targets
        assert_eq!(
            TargetPlatform::WindowsX86_64.normalize_output_path(PathBuf::from("test")),
            PathBuf::from("test.exe")
        );
        assert_eq!(
            TargetPlatform::WindowsX86_64.normalize_output_path(PathBuf::from("test.exe")),
            PathBuf::from("test.exe")
        );
        assert_eq!(
            default_output_path(Path::new("game/demo.aware"), TargetPlatform::WindowsX86_64),
            PathBuf::from("demo.exe")
        );
        assert_eq!(
            default_output_path(Path::new("game/demo.aware"), TargetPlatform::LinuxX86_64),
            PathBuf::from("demo")
        );
    }

    #[test]
    fn compiles_and_executes_while_loop_and_all_comparison_logical_ops() {
        let (lock, bridge_mods) = bridge_fixture();
        let src = r#"
            comp Position {
                x: Float,
            }

            comp Health {
                hp: Int,
            }

            fn main() -> Int r [Position, Health] w [Position, Health, OsConsole] {
                let count: Int = 4;
                let mut i: Int = 0;
                while (i < count) {
                    Position[i].x = 0.0;
                    Health[i].hp = i * 10;
                    i += 1;
                }

                let mut j: Int = 0;
                let mut survivors: Int = 0;
                while (j <= count - 1 && j >= 0) {
                    if (Health[j].hp > 0 && Position[j].x == 0.0) {
                        Position[j].x = Position[j].x + 2.5;
                        survivors += 1;
                    } else if (Health[j].hp == 0 || Position[j].x != 0.0) {
                        Health[j].hp = 0;
                    }
                    j += 1;
                }

                if (Position[1].x > 0.0) {
                    os_log("survivors", survivors);
                }
                return 0;
            }
        "#;

        let prog = parse(src);
        audit_in_memory("game/ctrl.aware", &prog, Some(&lock), &bridge_mods)
            .expect("Stage 3 audit should pass");

        let c_code = generate_c(&prog, &bridge_mods, TargetPlatform::LinuxX86_64)
            .expect("Stage 4 codegen should succeed");

        // Confirm all 8 comparison/logical operators and while/if/else lowered cleanly
        assert!(c_code.contains("while ("));
        assert!(c_code.contains("<="));
        assert!(c_code.contains(">="));
        assert!(c_code.contains("&&"));
        assert!(c_code.contains("||"));
        assert!(c_code.contains("=="));
        assert!(c_code.contains("!="));

        let bin_path = env::temp_dir().join(format!("awarec_ctrl_test_{}", process::id()));
        compile_c_to_binary(&c_code, &bin_path, None, TargetPlatform::LinuxX86_64)
            .expect("C compilation should succeed");

        let run_out = Command::new(&bin_path)
            .output()
            .expect("compiled binary should execute");
        let _ = fs::remove_file(&bin_path);

        assert!(run_out.status.success());
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        assert!(
            stdout.contains("[aware] survivors: 3"),
            "expected 3 survivors (slots 1,2,3 have hp>0), got:\n{stdout}"
        );
    }

    #[test]
    fn emits_and_executes_typed_dynamic_list_with_growth_and_bounds_catch() {
        let (lock, bridge_mods) = bridge_fixture();
        let src = r#"
            comp Health {
                hp: Int,
            }

            fn main() -> Int r [Health] w [Health, OsConsole] {
                let scores: List<Int> = List.new();
                let mut i: Int = 0;
                while (i < 12) {
                    scores.push(i + 1);
                    i += 1;
                }
                scores.set(0, 100);

                let mut sum: Int = 0;
                let mut j: Int = 0;
                while (j < scores.len()) {
                    sum += scores.get(j);
                    j += 1;
                }
                os_log("list_sum", sum);

                scores.clear();
                os_log("list_after_clear", scores.len());

                Health[0].hp = 50;
                try skip (Health) {
                    let bad: Int = scores.get(99);
                    Health[0].hp = Health[0].hp - bad;
                } catch {
                    Health[0].hp = 1;
                }
                os_log("hp_after_oob_catch", Health[0].hp);
                return 0;
            }
        "#;

        let prog = parse(src);
        audit_in_memory("game/list_e2e.aware", &prog, Some(&lock), &bridge_mods)
            .expect("Stage 3 audit should pass");

        let c_code = generate_c(&prog, &bridge_mods, TargetPlatform::LinuxX86_64)
            .expect("Stage 4 codegen should succeed");

        assert!(c_code.contains("AwareList_Int"));
        assert!(c_code.contains("realloc(list->data"));
        assert!(c_code.contains("aware_list_Int_get("));
        assert!(c_code.contains("aware_list_Int_set("));
        assert!(c_code.contains("aware_bounds_fail("));

        let bin_path = env::temp_dir().join(format!("awarec_list_e2e_{}", process::id()));
        compile_c_to_binary(&c_code, &bin_path, None, TargetPlatform::LinuxX86_64)
            .expect("C compilation should succeed");

        let run_out = Command::new(&bin_path)
            .output()
            .expect("compiled binary should execute");
        let _ = fs::remove_file(&bin_path);

        assert!(run_out.status.success());
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        // Sum of 1..12 is 78; replacing 1 with 100 gives 177.
        assert!(
            stdout.contains("[aware] list_sum: 177"),
            "expected list_sum 177, got:\n{stdout}"
        );
        assert!(
            stdout.contains("[aware] list_after_clear: 0"),
            "expected list_after_clear 0, got:\n{stdout}"
        );
        assert!(
            stdout.contains("[aware] hp_after_oob_catch: 1"),
            "expected OOB inside try (Health) to jump to catch and set hp=1, got:\n{stdout}"
        );
    }

    #[test]
    fn list_out_of_bounds_outside_try_aborts_with_line_info() {
        let src = r#"
            fn main() -> Int r [] w [] {
                let xs = List<Int>.new();
                xs.push(10);
                let bad: Int = xs.get(5);
                return bad;
            }
        "#;

        let prog = parse(src);
        audit_in_memory("game/list_oob.aware", &prog, None, &[])
            .expect("Stage 3 audit should pass");

        let c_code = generate_c(&prog, &[], TargetPlatform::LinuxX86_64)
            .expect("Stage 4 codegen should succeed");

        let bin_path = env::temp_dir().join(format!("awarec_list_oob_{}", process::id()));
        compile_c_to_binary(&c_code, &bin_path, None, TargetPlatform::LinuxX86_64)
            .expect("C compilation should succeed");

        let run_out = Command::new(&bin_path)
            .output()
            .expect("compiled binary should execute");
        let _ = fs::remove_file(&bin_path);

        assert!(
            !run_out.status.success(),
            "expected non-zero exit on out-of-bounds outside try"
        );
        let stderr = String::from_utf8_lossy(&run_out.stderr);
        assert!(
            stderr.contains("index out of bounds at line 5") && stderr.contains("index=5, len=1"),
            "expected line-numbered bounds error on stderr, got:\n{stderr}"
        );
    }

    #[test]
    fn compiles_and_executes_fs_bridge_and_try_missing_file_recovery() {
        let io_src = r#"
            extern fn aware_rt_log(tag: String, code: Int) -> Int;
            fn os_log(tag: String, code: Int) -> Int {
                let rc: Int = aware_rt_log(tag, code);
                return rc;
            }
        "#;
        let fs_src = r#"
            extern fn aware_rt_read_file(path: String) -> String;
            extern fn aware_rt_write_file(path: String, content: String) -> Bool;
            extern fn aware_rt_file_exists(path: String) -> Bool;
            fn fs_read(path: String) -> String {
                let data: String = aware_rt_read_file(path);
                return data;
            }
            fn fs_write(path: String, content: String) -> Bool {
                let ok: Bool = aware_rt_write_file(path, content);
                return ok;
            }
            fn fs_exists(path: String) -> Bool {
                let present: Bool = aware_rt_file_exists(path);
                return present;
            }
        "#;
        let lock_text = format!(
            "file os_bridge/io.aware sha256={}\n\
             file os_bridge/fs.aware sha256={}\n\
             export os_log from os_bridge/io.aware r=[] w=[OsConsole]\n\
             export fs_read from os_bridge/fs.aware r=[OsFs] w=[]\n\
             export fs_write from os_bridge/fs.aware r=[] w=[OsFs]\n\
             export fs_exists from os_bridge/fs.aware r=[OsFs] w=[]\n",
            sha256_hex(io_src.as_bytes()),
            sha256_hex(fs_src.as_bytes())
        );
        let lock = BridgeLock::parse(&lock_text).unwrap();
        let mods = vec![
            ("os_bridge/io.aware".to_string(), parse(io_src)),
            ("os_bridge/fs.aware".to_string(), parse(fs_src)),
        ];

        let tmp_file = env::temp_dir().join(format!("awarec_fs_test_{}.txt", process::id()));
        let tmp_path_str = tmp_file.to_string_lossy().replace('\\', "/");
        let missing_path = env::temp_dir()
            .join(format!("awarec_missing_{}.txt", process::id()))
            .to_string_lossy()
            .replace('\\', "/");

        let src = format!(
            r#"
            comp Health {{
                hp: Int,
            }}

            fn main() -> Int r [Health, OsFs] w [Health, OsConsole, OsFs] {{
                let path: String = "{tmp_path_str}";
                let wrote: Bool = fs_write(path, "aware_saved_payload");
                if (wrote && fs_exists(path)) {{
                    let body: String = fs_read(path);
                    if (body == "aware_saved_payload") {{
                        os_log("fs_read_match", 1);
                    }}
                }}

                Health[0].hp = 77;
                try skip (Health) {{
                    let ghost: String = fs_read("{missing_path}");
                    if (ghost != "") {{
                        Health[0].hp = 999;
                    }}
                }}
                os_log("fs_missing_recovered_hp", Health[0].hp);
                return 0;
            }}
        "#
        );

        let prog = parse(&src);
        audit_in_memory("game/fs_e2e.aware", &prog, Some(&lock), &mods)
            .expect("Stage 3 audit should pass");

        let c_code = generate_c(&prog, &mods, TargetPlatform::LinuxX86_64)
            .expect("Stage 4 codegen should succeed");

        let bin_path = env::temp_dir().join(format!("awarec_fs_e2e_{}", process::id()));
        compile_c_to_binary(&c_code, &bin_path, None, TargetPlatform::LinuxX86_64)
            .expect("C compilation should succeed");

        let run_out = Command::new(&bin_path)
            .output()
            .expect("compiled binary should execute");
        let _ = fs::remove_file(&bin_path);
        let _ = fs::remove_file(&tmp_file);

        assert!(run_out.status.success());
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        assert!(
            stdout.contains("[aware] fs_read_match: 1"),
            "expected fs_read_match output, got:\n{stdout}"
        );
        assert!(
            stdout.contains("[aware] fs_missing_recovered_hp: 77"),
            "expected missing-file catch recovery output, got:\n{stdout}"
        );
    }

    #[test]
    fn compiles_and_executes_string_ops_conversions_and_try_recovery() {
        let (lock, bridge_mods) = bridge_fixture();
        let src = r#"
            comp Health {
                hp: Int,
            }

            fn main() -> Int r [Health] w [Health, OsConsole] {
                let prefix: String = "set_hp:";
                let cmd: String = prefix + int_to_str(250);
                if (cmd.starts_with("set_hp:") && cmd.contains("250") && cmd.char_at(7) == "2") {
                    let num_str: String = cmd.slice(7, cmd.len());
                    try rollback (Health) {
                        Health[0].hp = str_to_int(num_str);
                    }
                }
                os_log("parsed_hp", Health[0].hp);

                // Invalid integer inside try skip (Health) with custom catch -> recovers to 55
                try skip (Health) {
                    Health[0].hp = str_to_int("not_a_num");
                } catch {
                    Health[0].hp = 55;
                }
                os_log("bad_int_recovered_hp", Health[0].hp);

                // Out-of-bounds slice inside try skip (Health) -> recovers to 33
                try skip (Health) {
                    let bad_slice: String = cmd.slice(0, 999);
                    if (bad_slice != "") {
                        Health[0].hp = 1;
                    }
                } catch {
                    Health[0].hp = 33;
                }
                os_log("bad_slice_recovered_hp", Health[0].hp);
                return 0;
            }
        "#;

        let prog = parse(src);
        audit_in_memory("game/str_e2e.aware", &prog, Some(&lock), &bridge_mods)
            .expect("Stage 3 audit should pass");

        let c_code = generate_c(&prog, &bridge_mods, TargetPlatform::LinuxX86_64)
            .expect("Stage 4 codegen should succeed");

        assert!(c_code.contains("aware_str_concat("));
        assert!(c_code.contains("aware_str_starts_with("));
        assert!(c_code.contains("aware_str_contains("));
        assert!(c_code.contains("aware_str_char_at("));
        assert!(c_code.contains("aware_str_slice("));
        assert!(c_code.contains("aware_int_to_str("));
        assert!(c_code.contains("aware_str_to_int("));

        let bin_path = env::temp_dir().join(format!("awarec_str_e2e_{}", process::id()));
        compile_c_to_binary(&c_code, &bin_path, None, TargetPlatform::LinuxX86_64)
            .expect("C compilation should succeed");

        let run_out = Command::new(&bin_path)
            .output()
            .expect("compiled binary should execute");
        let _ = fs::remove_file(&bin_path);

        assert!(run_out.status.success());
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        assert!(
            stdout.contains("[aware] parsed_hp: 250"),
            "expected parsed_hp 250, got:\n{stdout}"
        );
        assert!(
            stdout.contains("[aware] bad_int_recovered_hp: 55"),
            "expected bad_int_recovered_hp 55, got:\n{stdout}"
        );
        assert!(
            stdout.contains("[aware] bad_slice_recovered_hp: 33"),
            "expected bad_slice_recovered_hp 33, got:\n{stdout}"
        );
    }

    #[test]
    fn compiles_and_executes_struct_enum_match_and_list_of_structs() {
        let (lock, bridge_mods) = bridge_fixture();
        let src = r#"
            comp Health {
                hp: Int,
            }

            struct CommandLog {
                raw: String,
                applied_hp: Int,
            }

            enum Command {
                SetHp(Int),
                Reset,
                Invalid,
            }

            fn parse_command(raw: String) -> Command r [] w [] {
                if (raw == "reset") {
                    return Command.Reset;
                }
                if (raw.starts_with("set_hp:")) {
                    let arg: String = raw.slice(7, raw.len());
                    let first: String = arg.char_at(0);
                    if (first != "-") {
                        return Command.SetHp(str_to_int(arg));
                    }
                }
                return Command.Invalid;
            }

            fn dispatch(cmd: Command) -> Int r [Health] w [Health] {
                try skip (Health) {
                    match cmd {
                        Command.SetHp(v) => {
                            Health[0].hp = v;
                        },
                        Command.Reset => {
                            Health[0].hp = 100;
                        },
                        Command.Invalid => {
                            fail "invalid command";
                        },
                    }
                } catch {
                    Health[0].hp = 50;
                }
                return Health[0].hp;
            }

            fn main() -> Int r [Health] w [Health, OsConsole] {
                let logs: List<CommandLog> = List.new();
                let r1: String = "set_hp:140";
                let r2: String = "reset";
                let r3: String = "bogus";

                let hp1: Int = dispatch(parse_command(r1));
                let hp2: Int = dispatch(parse_command(r2));
                let hp3: Int = dispatch(parse_command(r3));

                logs.push(CommandLog { raw: r1, applied_hp: hp1 });
                logs.push(CommandLog { raw: r2, applied_hp: hp2 });
                logs.push(CommandLog { raw: r3, applied_hp: hp3 });

                let mut i: Int = 0;
                let mut sum: Int = 0;
                while (i < logs.len()) {
                    let entry: CommandLog = logs.get(i);
                    os_log(entry.raw, entry.applied_hp);
                    sum += entry.applied_hp;
                    i += 1;
                }
                os_log("log_sum", sum);
                return 0;
            }
        "#;

        let prog = parse(src);
        audit_in_memory("game/enum_e2e.aware", &prog, Some(&lock), &bridge_mods)
            .expect("Stage 3 audit should pass");

        let c_code = generate_c(&prog, &bridge_mods, TargetPlatform::LinuxX86_64)
            .expect("Stage 4 codegen should succeed");

        assert!(c_code.contains("AwareStruct_CommandLog"));
        assert!(c_code.contains("AwareTag_Command"));
        assert!(c_code.contains("AwareEnum_Command"));
        assert!(c_code.contains("AwareList_CommandLog"));
        assert!(c_code.contains("switch (aware_match_0.tag)"));

        let bin_path = env::temp_dir().join(format!("awarec_enum_e2e_{}", process::id()));
        compile_c_to_binary(&c_code, &bin_path, None, TargetPlatform::LinuxX86_64)
            .expect("C compilation should succeed");

        let run_out = Command::new(&bin_path)
            .output()
            .expect("compiled binary should execute");
        let _ = fs::remove_file(&bin_path);

        assert!(run_out.status.success());
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        assert!(stdout.contains("[aware] set_hp:140: 140"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] reset: 100"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] bogus: 50"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] log_sum: 290"), "got:\n{stdout}");
    }

    #[test]
    fn compiles_and_executes_proc_exec_and_cli_args() {
        let io_src = r#"
            extern fn aware_rt_log(tag: String, code: Int) -> Int;
            fn os_log(tag: String, code: Int) -> Int {
                let rc: Int = aware_rt_log(tag, code);
                return rc;
            }
        "#;
        let proc_src = r#"
            extern fn aware_rt_exec(cmd: String) -> Int;
            extern fn aware_rt_arg_count() -> Int;
            extern fn aware_rt_arg_get(index: Int) -> String;
            fn proc_exec(cmd: String) -> Int {
                let rc: Int = aware_rt_exec(cmd);
                return rc;
            }
            fn cli_argc() -> Int {
                let n: Int = aware_rt_arg_count();
                return n;
            }
            fn cli_argv(index: Int) -> String {
                let a: String = aware_rt_arg_get(index);
                return a;
            }
        "#;
        let lock_text = format!(
            "file os_bridge/io.aware sha256={}\n\
             file os_bridge/proc.aware sha256={}\n\
             export os_log from os_bridge/io.aware r=[] w=[OsConsole]\n\
             export proc_exec from os_bridge/proc.aware r=[] w=[OsProc]\n\
             export cli_argc from os_bridge/proc.aware r=[OsProc] w=[]\n\
             export cli_argv from os_bridge/proc.aware r=[OsProc] w=[]\n",
            sha256_hex(io_src.as_bytes()),
            sha256_hex(proc_src.as_bytes())
        );
        let lock = BridgeLock::parse(&lock_text).unwrap();
        let mods = vec![
            ("os_bridge/io.aware".to_string(), parse(io_src)),
            ("os_bridge/proc.aware".to_string(), parse(proc_src)),
        ];

        let src = r#"
            fn main() -> Int r [OsProc] w [OsConsole, OsProc] {
                let argc: Int = cli_argc();
                os_log("argc", argc);
                if (argc > 1) {
                    let arg1: String = cli_argv(1);
                    if (arg1 == "--hello") {
                        os_log("arg1_match", 1);
                    }
                }
                let rc: Int = proc_exec("echo aware_subproc_ok");
                os_log("exec_rc", rc);
                return rc;
            }
        "#;

        let prog = parse(src);
        audit_in_memory("game/proc_e2e.aware", &prog, Some(&lock), &mods)
            .expect("Stage 3 audit should pass");

        let c_code = generate_c(&prog, &mods, TargetPlatform::LinuxX86_64)
            .expect("Stage 4 codegen should succeed");

        let bin_path = env::temp_dir().join(format!("awarec_proc_e2e_{}", process::id()));
        compile_c_to_binary(&c_code, &bin_path, None, TargetPlatform::LinuxX86_64)
            .expect("C compilation should succeed");

        let run_out = Command::new(&bin_path)
            .arg("--hello")
            .output()
            .expect("compiled binary should execute");
        let _ = fs::remove_file(&bin_path);

        assert!(run_out.status.success());
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        assert!(stdout.contains("[aware] argc: 2"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] arg1_match: 1"), "got:\n{stdout}");
        assert!(stdout.contains("aware_subproc_ok"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] exec_rc: 0"), "got:\n{stdout}");
    }

    #[test]
    fn executes_all_four_try_policies_rollback_clamp_skip_and_halt() {
        let (lock, bridge_mods) = bridge_fixture();
        // 1. Test rollback (multi-component), clamp (numeric + OOB index), and skip (OOB abort)
        let src = r#"
            comp Health {
                hp: Int,
            }

            comp Position {
                x: Float,
            }

            fn main() -> Int r [Health, Position] w [Health, Position, OsConsole] {
                Health[0].hp = 100;
                Position[0].x = 12.0;

                // rollback: mutates both Health and Position, then fails -> both restored!
                try rollback (Health, Position) {
                    Health[0].hp = 15;
                    Position[0].x = 999.0;
                    fail "abort transaction";
                }
                os_log("rollback_hp", Health[0].hp);
                if (Position[0].x == 12.0) {
                    os_log("rollback_pos_ok", 1);
                }

                // clamp: underflows Int and Float -> clamped to 0 without failing!
                try clamp (Health, Position) {
                    Health[0].hp -= 250;
                    Position[0].x = Position[0].x - 50.0;
                }
                os_log("clamp_hp", Health[0].hp);
                if (Position[0].x == 0.0) {
                    os_log("clamp_pos_ok", 1);
                }

                // skip: OOB index aborts remaining lines cleanly and continues
                Health[0].hp = 42;
                try skip (Health) {
                    let bad: Int = Health[9999].hp;
                    Health[0].hp = bad;
                }
                os_log("skip_hp", Health[0].hp);
                return 0;
            }
        "#;

        let prog = parse(src);
        audit_in_memory("game/policies.aware", &prog, Some(&lock), &bridge_mods)
            .expect("Stage 3 audit should pass");
        let c_code = generate_c(&prog, &bridge_mods, TargetPlatform::LinuxX86_64)
            .expect("Stage 4 codegen should succeed");

        let bin_path = env::temp_dir().join(format!("awarec_pol_e2e_{}", process::id()));
        compile_c_to_binary(&c_code, &bin_path, None, TargetPlatform::LinuxX86_64)
            .expect("C compilation should succeed");
        let run_out = Command::new(&bin_path)
            .output()
            .expect("compiled binary should execute");
        let _ = fs::remove_file(&bin_path);

        assert!(run_out.status.success());
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        assert!(stdout.contains("[aware] rollback_hp: 100"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] rollback_pos_ok: 1"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] clamp_hp: 0"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] clamp_pos_ok: 1"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] skip_hp: 42"), "got:\n{stdout}");

        // 2. Test halt: prints clear runtime error to stderr and exits non-zero
        let halt_src = r#"
            comp Health {
                hp: Int,
            }

            fn main() -> Int r [Health] w [Health] {
                Health[0].hp = 10;
                try halt (Health) {
                    Health[0].hp -= 50;
                    if (Health[0].hp < 0) {
                        fail "critical health failure";
                    }
                }
                return Health[0].hp;
            }
        "#;
        let halt_prog = parse(halt_src);
        audit_in_memory("game/halt.aware", &halt_prog, None, &[])
            .expect("halt test should pass Stage 3");
        let halt_c = generate_c(&halt_prog, &[], TargetPlatform::LinuxX86_64)
            .expect("halt codegen should succeed");
        let halt_bin = env::temp_dir().join(format!("awarec_halt_e2e_{}", process::id()));
        compile_c_to_binary(&halt_c, &halt_bin, None, TargetPlatform::LinuxX86_64)
            .expect("halt C compilation should succeed");
        let halt_out = Command::new(&halt_bin)
            .output()
            .expect("halt binary should execute");
        let _ = fs::remove_file(&halt_bin);

        assert!(
            !halt_out.status.success(),
            "expected non-zero exit from try halt"
        );
        let stderr = String::from_utf8_lossy(&halt_out.stderr);
        assert!(
            stderr.contains("aware halt (Health): critical health failure"),
            "expected halt diagnostic on stderr, got:\n{stderr}"
        );
    }

    #[test]
    fn emits_generic_extern_c_ffi_declarations_and_calls() {
        let bridge_src = r#"
            extern fn sdl_poll_quit() -> Int r [Input] w [];
        "#;
        let hash = sha256_hex(bridge_src.as_bytes());
        let lock_text = format!(
            "file os_bridge/sdl_custom.aware sha256={hash}\n\
             export sdl_poll_quit from os_bridge/sdl_custom.aware r=[Input] w=[]\n"
        );
        let lock = BridgeLock::parse(&lock_text).unwrap();
        let mods = vec![("os_bridge/sdl_custom.aware".to_string(), parse(bridge_src))];

        let src = r#"
            fn main() -> Int r [Input] w [] {
                let q: Int = sdl_poll_quit();
                return q;
            }
        "#;
        let prog = parse(src);
        audit_in_memory("game/ffi.aware", &prog, Some(&lock), &mods)
            .expect("Stage 3 audit should pass");
        let c_code = generate_c(&prog, &mods, TargetPlatform::LinuxX86_64)
            .expect("Stage 4 codegen should succeed");

        assert!(
            c_code.contains("extern int64_t sdl_poll_quit(void);"),
            "expected extern C declaration, got:\n{c_code}"
        );
        assert!(
            c_code.contains("int64_t aware_v_q = sdl_poll_quit();"),
            "expected direct extern call, got:\n{c_code}"
        );
    }

    #[test]
    fn dependency_check_reports_actionable_error_when_sdl3_missing() {
        let cc = find_c_compiler(TargetPlatform::LinuxX86_64).expect("gcc should be available");
        // Simulate missing system SDL3 headers with -nostdinc so the probe fails cleanly.
        let err = check_sdl3_available(
            &cc,
            TargetPlatform::LinuxX86_64,
            &[],
            &["-nostdinc".to_string()],
        )
        .expect_err("expected missing SDL3 dependency error");
        assert!(
            err.message.contains("Missing SDL3 development library")
                && err.message.contains("SDL3-devel")
                && err.message.contains("libsdl3-dev"),
            "unexpected missing SDL3 message: {}",
            err.message
        );
    }

    #[test]
    fn compiles_and_executes_casts_pure_math_intrinsics_and_for_range_loops() {
        let (lock, bridge_mods) = bridge_fixture();
        let src = r#"
            comp Sample {
                val: Float,
            }

            fn pure_math_check(n: Int) -> Int r [] w [] {
                let mut total: Int = 0;
                for i in 1..n {
                    let sq: Float = sqrt((i * i) as Float);
                    let a_i: Int = abs(-i);
                    let a_f: Float = abs(-sq);
                    let lo_i: Int = min(a_i, 3);
                    let hi_i: Int = max(lo_i, 2);
                    let cl_i: Int = clamp(hi_i * 10, 15, 25);
                    let cl_f: Float = clamp(max(min(a_f, 4.0), 1.0), 1.5, 3.5);
                    total += cl_i + (cl_f as Int);
                }
                return total;
            }

            fn main() -> Int r [Sample] w [Sample, OsConsole] {
                for i in 0..4 {
                    Sample[i].val = sqrt((i as Float) * 4.0);
                }
                let mut acc: Float = 0.0;
                for j in 0..4 {
                    acc += Sample[j].val;
                }
                os_log("soa_sqrt_sum_x10", (acc * 10.0) as Int);

                let m: Int = pure_math_check(5);
                os_log("pure_math_total", m);
                return 0;
            }
        "#;

        let prog = parse(src);
        audit_in_memory("game/ergonomics_e2e.aware", &prog, Some(&lock), &bridge_mods)
            .expect("Stage 3 audit should pass");
        let c_code = generate_c(&prog, &bridge_mods, TargetPlatform::LinuxX86_64)
            .expect("Stage 4 codegen should succeed");

        assert!(c_code.contains("((double)("));
        assert!(c_code.contains("((int64_t)("));
        assert!(c_code.contains("sqrt("));
        assert!(c_code.contains("for (int64_t aware_v_i = "));

        let bin_path = env::temp_dir().join(format!("awarec_ergo_e2e_{}", process::id()));
        compile_c_to_binary(&c_code, &bin_path, None, TargetPlatform::LinuxX86_64)
            .expect("C compilation should succeed (including -lm for sqrt)");

        let run_out = Command::new(&bin_path)
            .output()
            .expect("compiled binary should execute");
        let _ = fs::remove_file(&bin_path);

        assert!(run_out.status.success());
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        // Sample[0..4].val = sqrt(0)=0, sqrt(4)=2, sqrt(8)=2.8284, sqrt(12)=3.4641 -> sum ≈ 8.2925 -> *10 as Int = 82
        assert!(
            stdout.contains("[aware] soa_sqrt_sum_x10: 82"),
            "expected soa_sqrt_sum_x10: 82, got:\n{stdout}"
        );
        // i=1: hi_i=2 -> cl_i=20, cl_f=1.5 -> 1 -> 21
        // i=2: hi_i=2 -> cl_i=20, cl_f=2.0 -> 2 -> 22
        // i=3: hi_i=3 -> cl_i=25, cl_f=3.0 -> 3 -> 28
        // i=4: hi_i=3 -> cl_i=25, cl_f=3.5 -> 3 -> 28
        // total = 21 + 22 + 28 + 28 = 99
        assert!(
            stdout.contains("[aware] pure_math_total: 99"),
            "expected pure_math_total: 99, got:\n{stdout}"
        );
    }

    #[test]
    fn compiles_and_executes_top_level_consts_and_break_continue() {
        let (lock, bridge_mods) = bridge_fixture();
        let src = r#"
            const MAX_ITEMS: Int = 10;
            const SKIP_IDX: Int = 3;
            const STOP_IDX: Int = 6;
            const FACTOR: Float = 1.5;
            const USE_LOOP: Bool = true;
            const TAG: String = "const_loop_sum";

            fn main() -> Int r [] w [OsConsole] {
                let mut sum: Int = 0;
                for i in 0..MAX_ITEMS {
                    if (i == SKIP_IDX) {
                        continue;
                    }
                    if (i == STOP_IDX) {
                        break;
                    }
                    sum += i;
                }

                let mut steps: Int = 0;
                while (USE_LOOP) {
                    steps += 1;
                    if (steps < 4) {
                        continue;
                    }
                    break;
                }

                let scaled: Int = ((sum as Float) * FACTOR) as Int;
                os_log(TAG, scaled + steps);
                return 0;
            }
        "#;

        let prog = parse(src);
        audit_in_memory("game/const_ctrl_e2e.aware", &prog, Some(&lock), &bridge_mods)
            .expect("Stage 3 audit should pass");
        let c_code = generate_c(&prog, &bridge_mods, TargetPlatform::LinuxX86_64)
            .expect("Stage 4 codegen should succeed");

        assert!(c_code.contains("#define aware_c_MAX_ITEMS (10LL)"));
        assert!(c_code.contains("continue;"));
        assert!(c_code.contains("break;"));

        let bin_path = env::temp_dir().join(format!("awarec_const_ctrl_e2e_{}", process::id()));
        compile_c_to_binary(&c_code, &bin_path, None, TargetPlatform::LinuxX86_64)
            .expect("C compilation should succeed");
        let run_out = Command::new(&bin_path)
            .output()
            .expect("compiled binary should execute");
        let _ = fs::remove_file(&bin_path);

        assert!(run_out.status.success());
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        // i in 0..6 skipping 3 -> 0+1+2+4+5 = 12; scaled = (12 * 1.5) as Int = 18; steps = 4 -> 22
        assert!(
            stdout.contains("[aware] const_loop_sum: 22"),
            "expected const_loop_sum: 22, got:\n{stdout}"
        );
    }

    #[test]
    fn windows_sdl3_options_configures_mingw_include_lib_flags_and_dll() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut opts = BuildOptions {
            requires_sdl3: true,
            ..BuildOptions::default()
        };
        configure_windows_sdl3_options(Some(root), &mut opts);

        assert!(
            opts.extra_include_dirs
                .iter()
                .any(|p| p.ends_with("os_bridge/win32/include")),
            "expected os_bridge/win32/include in include dirs: {:?}",
            opts.extra_include_dirs
        );
        assert!(
            opts.extra_link_flags
                .iter()
                .any(|f| f.starts_with("-L") && f.ends_with("os_bridge/win32/lib")),
            "expected -L.../os_bridge/win32/lib in link flags: {:?}",
            opts.extra_link_flags
        );
        assert!(opts.extra_link_flags.iter().any(|f| f == "-lSDL3"));
        assert!(opts.extra_link_flags.iter().any(|f| f == "-mwindows"));
        assert!(
            opts.sdl3_dll_path
                .as_ref()
                .is_some_and(|p| p.ends_with("os_bridge/win32/bin/SDL3.dll")),
            "expected SDL3.dll path, got: {:?}",
            opts.sdl3_dll_path
        );
    }

    #[test]
    fn compiles_and_executes_inferred_locals_and_nested_stack_value_structs() {
        let (lock, bridge_mods) = bridge_fixture();
        // Deliberately declare outer struct `Rect` BEFORE inner struct `Vec2`
        // to verify topological C11 typedef ordering before function prototypes.
        let src = r#"
            struct Rect {
                pos: Vec2,
                size: Vec2,
            }

            struct Vec2 {
                x: Float,
                y: Float,
            }

            fn make_vec(x: Float, y: Float) -> Vec2 r [] w [] {
                return Vec2 { x: x, y: y };
            }

            fn translate_and_scale(rect: Rect, dx: Float, dy: Float, scale: Float) -> Rect r [] w [] {
                let mut out = rect;
                out.pos.x += dx;
                out.pos.y += dy;
                out.size.x = out.size.x * scale;
                out.size.y = out.size.y * scale;
                return out;
            }

            fn main() -> Int r [] w [OsConsole] {
                let count = 3;
                let mut speed = 10.0;
                speed += 5.0;
                let dist = 12.0;
                let hit = dist < 18.0;

                let mut box_a = Rect {
                    pos: make_vec(1.0, 2.0),
                    size: Vec2 { x: 4.0, y: 5.0 },
                };
                box_a.pos.x = box_a.pos.x + (count as Float);

                let box_b = translate_and_scale(box_a, 2.0, 3.0, 2.0);
                // box_a.pos = (4, 2) -> box_b.pos = (6, 5), box_b.size = (8, 10)
                // sum = 6 + 5 + 8 + 10 + 15 = 44
                let total = box_b.pos.x + box_b.pos.y + box_b.size.x + box_b.size.y + speed;
                if (hit) {
                    os_log("struct_total", total as Int);
                    return 0;
                }
                return 1;
            }
        "#;

        let prog = parse(src);
        audit_in_memory("game/value_struct_e2e.aware", &prog, Some(&lock), &bridge_mods)
            .expect("Stage 3 audit should pass");
        let c_code = generate_c(&prog, &bridge_mods, TargetPlatform::LinuxX86_64)
            .expect("Stage 4 codegen should succeed");

        // Verify topological C11 ordering: Vec2 must be emitted before Rect, and both before prototypes.
        let vec2_pos = c_code
            .find("} AwareStruct_Vec2;")
            .expect("expected AwareStruct_Vec2 typedef");
        let rect_pos = c_code
            .find("} AwareStruct_Rect;")
            .expect("expected AwareStruct_Rect typedef");
        let proto_pos = c_code
            .find("static AwareStruct_Rect aware_fn_translate_and_scale")
            .expect("expected function prototype using AwareStruct_Rect");
        assert!(
            vec2_pos < rect_pos && rect_pos < proto_pos,
            "expected topological order Vec2 < Rect < prototypes"
        );

        let bin_path = env::temp_dir().join(format!("awarec_value_struct_e2e_{}", process::id()));
        compile_c_to_binary(&c_code, &bin_path, None, TargetPlatform::LinuxX86_64)
            .expect("C compilation should succeed with zero warnings");
        let run_out = Command::new(&bin_path)
            .output()
            .expect("compiled binary should execute");
        let _ = fs::remove_file(&bin_path);

        assert!(run_out.status.success());
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        assert!(
            stdout.contains("[aware] struct_total: 44"),
            "expected struct_total: 44, got:\n{stdout}"
        );
    }

    #[test]
    fn compiles_and_executes_fixed_stack_arrays_bitwise_ops_and_enum_coloncolon() {
        let (lock, bridge_mods) = bridge_fixture();
        let src = r#"
            const N: Int = 4;

            enum Op {
                Add,
                Xor,
                Scale(Int),
            }

            struct Frame {
                pts: [Vec2; 2],
                flags: [Int; N],
            }

            struct Vec2 {
                x: Float,
                y: Float,
            }

            fn bump_all(vals: [Int; N]) -> [Int; N] r [] w [] {
                let mut out = vals;
                for i in 0..N {
                    out[i] += 1;
                }
                return out;
            }

            fn apply_op(op: Op, a: Int, b: Int) -> Int r [] w [] {
                if (op == Op::Add) {
                    return a + b;
                }
                match op {
                    Op::Add => { return a + b; },
                    Op::Xor => { return a ^ b; },
                    Op::Scale(k) => { return (a + b) * k; },
                }
            }

            fn main() -> Int r [] w [OsConsole] {
                let mut zeros = [0; N];
                zeros[0] = 1;
                let mut frame = Frame {
                    pts: [Vec2 { x: 1.0, y: 2.0 }, Vec2 { x: 3.0, y: 4.0 }],
                    flags: [zeros[0], 2, 4, 8],
                };
                frame.pts[0].x += 4.0;
                frame.flags = bump_all(frame.flags);
                frame.flags[3] = frame.flags[3] + 1;

                // flags = [2, 3, 5, 10] -> sum = 20
                let mut fsum = 0;
                for i in 0..N {
                    fsum += frame.flags[i];
                }

                // Bitwise precedence checks:
                // 1 << 2 + 1 == 1 << 3 == 8
                // 1 | 2 & 3 == 1 | 2 == 3
                // (48 >> 2) ^ 5 == 12 ^ 5 == 9
                let b1 = 1 << 2 + 1;
                let b2 = 1 | 2 & 3;
                let b3 = (48 >> 2) ^ 5;
                let bit_total = b1 + b2 + b3; // 8 + 3 + 9 = 20

                // Enum :: construction, equality, and match:
                let r1 = apply_op(Op::Add, 3, 4);        // 7
                let r2 = apply_op(Op::Xor, 10, 6);       // 12
                let r3 = apply_op(Op::Scale(2), 2, 3);   // 10
                let op_sum = r1 + r2 + r3;               // 29

                // pts sum: (5 + 2) + (3 + 4) = 14
                let pts_sum = (frame.pts[0].x + frame.pts[0].y + frame.pts[1].x + frame.pts[1].y) as Int;

                // Total = 20 + 20 + 29 + 14 = 83
                os_log("arr_bit_enum", fsum + bit_total + op_sum + pts_sum);
                return 0;
            }
        "#;

        let prog = parse(src);
        audit_in_memory("game/arr_bit_enum_e2e.aware", &prog, Some(&lock), &bridge_mods)
            .expect("Stage 3 audit should pass");
        let c_code = generate_c(&prog, &bridge_mods, TargetPlatform::LinuxX86_64)
            .expect("Stage 4 codegen should succeed");

        assert!(c_code.contains("AwareArray_Int_4"));
        assert!(c_code.contains("AwareArray_Vec2_2"));
        assert!(c_code.contains("aware_enum_eq_Op"));

        let bin_path = env::temp_dir().join(format!("awarec_arr_bit_enum_e2e_{}", process::id()));
        compile_c_to_binary(&c_code, &bin_path, None, TargetPlatform::LinuxX86_64)
            .expect("C compilation should succeed with zero warnings");
        let run_out = Command::new(&bin_path)
            .output()
            .expect("compiled binary should execute");
        let _ = fs::remove_file(&bin_path);

        assert!(run_out.status.success());
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        assert!(
            stdout.contains("[aware] arr_bit_enum: 83"),
            "expected arr_bit_enum: 83, got:\n{stdout}"
        );
    }

    #[test]
    fn compiles_and_executes_multifile_namespaced_imports_with_ceilings() {
        let dir = env::temp_dir().join(format!("awarec_ns_codegen_e2e_{}", process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("os_bridge")).unwrap();
        fs::create_dir_all(dir.join("systems")).unwrap();

        fs::write(
            dir.join("os_bridge").join("io.aware"),
            r#"
                extern fn aware_rt_log(tag: String, code: Int) -> Int;
                fn os_log(tag: String, code: Int) -> Int {
                    let rc: Int = aware_rt_log(tag, code);
                    return rc;
                }
            "#,
        )
        .unwrap();
        crate::audit::generate_bridge_lock(&dir).expect("bridge.lock should generate");

        // Pure module `math.aware` defines `compute` and `Vec2`
        fs::write(
            dir.join("math.aware"),
            r#"
                const SCALE: Int = 2;
                struct Vec2 { x: Int, y: Int }
                fn compute(v: Vec2) -> Int r [] w [] {
                    return (v.x + v.y) * SCALE;
                }
            "#,
        )
        .unwrap();

        // Bounded module `systems/hud.aware` ALSO defines `compute` and `Vec2` (same names — zero collision!)
        fs::write(
            dir.join("systems").join("hud.aware"),
            r#"
                struct Vec2 { u: Int, v: Int }
                enum Status { Ready, Boost(Int) }
                fn compute(pos: Vec2, st: Status) -> Int r [Health] w [Health] {
                    let bonus = pos.u + pos.v;
                    match st {
                        Status::Ready => { Health[0].hp += bonus; },
                        Status::Boost(extra) => { Health[0].hp += bonus + extra; },
                    }
                    return Health[0].hp;
                }
            "#,
        )
        .unwrap();

        let main_path = dir.join("main.aware");
        let main_src = r#"
            import "math.aware";
            import "systems/hud.aware" r [Health] w [Health];

            comp Health { hp: Int }

            fn compute() -> Int r [] w [] { return 5; }

            fn main() -> Int r [Health] w [Health, OsConsole] {
                Health[0].hp = 10;
                let mv = math::Vec2 { x: 3, y: 4 };
                let hv = hud::Vec2 { u: 1, v: 2 };
                // math::compute(3,4) = 14, local compute() = 5, hud::compute adds 1+2+19 = 22 -> Health[0].hp = 32
                let boost = math::compute(mv) + compute();
                let final_hp = hud::compute(hv, hud::Status::Boost(boost));
                os_log("ns_import_hp", final_hp);
                return 0;
            }
        "#;
        fs::write(&main_path, main_src).unwrap();

        let audited = crate::audit::audit_project_file(&main_path, &parse(main_src))
            .expect("multi-file namespaced project should pass Stage 3");
        let c_code = generate_c(
            &audited.merged_program,
            &audited.bridge_modules,
            TargetPlatform::LinuxX86_64,
        )
        .expect("Stage 4 codegen should succeed");

        assert!(c_code.contains("aware_fn_m1_math__compute"));
        assert!(c_code.contains("aware_fn_m2_hud__compute"));
        assert!(c_code.contains("aware_fn_compute"));

        let bin_path = dir.join("ns_app");
        compile_c_to_binary(&c_code, &bin_path, None, TargetPlatform::LinuxX86_64)
            .expect("C compilation should succeed with zero warnings");
        let run_out = Command::new(&bin_path)
            .output()
            .expect("compiled binary should execute");
        let _ = fs::remove_dir_all(&dir);

        assert!(run_out.status.success());
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        assert!(
            stdout.contains("[aware] ns_import_hp: 32"),
            "expected ns_import_hp: 32, got:\n{stdout}"
        );
    }

    #[test]
    fn compiles_and_executes_fixed_str_in_comp_struct_array_and_nested_brief_loop_reuse() {
        let src = r#"
            const LABEL_CAP: Int = 32;

            comp Entity {
                name: Str<LABEL_CAP>,
            }

            struct TagCard {
                title: Str<16>,
                slots: [Str<16>; 3],
            }

            fn make_card(prefix: Str<8>) -> TagCard r [] w [] {
                let mut card = TagCard {
                    title: "card",
                    slots: ["s0", "s1", "s2"],
                };
                brief {
                    let combined = prefix + "_" + card.title;
                    card.title = combined;
                    brief {
                        let inner = prefix + "_" + card.slots[1];
                        card.slots[1] = inner;
                    }
                }
                return card;
            }

            fn main() -> Int r [Entity] w [Entity, OsConsole] {
                // Allocate ~40 bytes per iteration across 5,000 iterations (~200 KiB total > 64 KiB arena).
                // This succeeds only because `brief` restores its bump offset on every iteration.
                let mut total_len = 0;
                for i in 0..5000 {
                    brief {
                        let outer = "iter_payload_0123456789_" + int_to_str(i);
                        brief {
                            let nested = outer + "_sub";
                            total_len += nested.len();
                        }
                        if (i == 4999) {
                            Entity[0].name = outer;
                        }
                    }
                }

                let card = make_card(Str<8>.from("hero"));
                os_log(Entity[0].name, total_len);
                os_log(card.title, card.slots[1].len());
                os_log(card.slots[1], card.slots[2].len());
                return 0;
            }
        "#;

        let program = parse(src);
        let (lock, bridge) = bridge_fixture();
        audit_in_memory("brief_loop_test.aware", &program, Some(&lock), &bridge)
            .expect("Str<N> and nested brief loop reuse program should pass Stage 3");
        let c_code = generate_c_with_file(
            "brief_loop_test.aware",
            &program,
            &bridge,
            TargetPlatform::LinuxX86_64,
        )
        .expect("Stage 4 codegen should succeed");

        // Verify zero-heap flat C11 struct layout and O(1) offset restore without zeroing buffer bytes
        assert!(c_code.contains("char data[33u];"));
        assert!(c_code.contains("} AwareStr_32;"));
        assert!(c_code.contains("size_t aware_brief_saved_"));
        assert!(c_code.contains("aware_brief_offset = aware_brief_saved_"));
        assert!(!c_code.contains("memset(aware_brief_buf"));

        let bin_path = std::env::temp_dir().join(format!(
            "awarec_fixed_str_brief_test_{}",
            std::process::id()
        ));
        compile_c_to_binary(&c_code, &bin_path, None, TargetPlatform::LinuxX86_64)
            .expect("C compilation should succeed with zero warnings");
        let run_out = Command::new(&bin_path)
            .output()
            .expect("compiled binary should execute");
        let _ = fs::remove_file(&bin_path);

        assert!(
            run_out.status.success(),
            "binary failed: stderr={}",
            String::from_utf8_lossy(&run_out.stderr)
        );
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        assert!(
            stdout.contains("[aware] iter_payload_0123456789_4999:"),
            "expected final Entity[0].name log, got:\n{stdout}"
        );
        assert!(
            stdout.contains("[aware] hero_card: 7"),
            "expected hero_card: 7, got:\n{stdout}"
        );
        assert!(
            stdout.contains("[aware] hero_s1: 2"),
            "expected hero_s1: 2, got:\n{stdout}"
        );
    }

    #[test]
    fn fixed_str_runtime_copy_overflow_logs_diagnostics_and_exits_nonzero() {
        let src = r#"
            comp Player {
                name: Str<8>,
            }

            fn main() -> Int r [Player] w [Player, OsConsole] {
                brief {
                    let dynamic_long = "player_" + int_to_str(123456);
                    Player[0].name = dynamic_long;
                }
                os_log(Player[0].name, 0);
                return 0;
            }
        "#;

        let program = parse(src);
        let (lock, bridge) = bridge_fixture();
        audit_in_memory("str_overflow_test.aware", &program, Some(&lock), &bridge)
            .expect("dynamic runtime overflow test should pass Stage 3");
        let c_code = generate_c_with_file(
            "str_overflow_test.aware",
            &program,
            &bridge,
            TargetPlatform::LinuxX86_64,
        )
        .expect("Stage 4 codegen should succeed");

        let bin_path = std::env::temp_dir().join(format!(
            "awarec_str_overflow_test_{}",
            std::process::id()
        ));
        compile_c_to_binary(&c_code, &bin_path, None, TargetPlatform::LinuxX86_64)
            .expect("C compilation should succeed with zero warnings");
        let run_out = Command::new(&bin_path)
            .output()
            .expect("compiled binary should execute");
        let _ = fs::remove_file(&bin_path);

        assert!(
            !run_out.status.success(),
            "expected non-zero exit on Str<8> runtime copy overflow"
        );
        let stderr = String::from_utf8_lossy(&run_out.stderr);
        assert!(
            stderr.contains("Str<8> overflow")
                && stderr.contains("Player[...].name")
                && stderr.contains("str_overflow_test.aware:9")
                && stderr.contains("received 13 bytes")
                && stderr.contains("max capacity 8"),
            "expected clear Str<N> runtime overflow diagnostic on stderr, got:\n{stderr}"
        );
    }

    #[test]
    fn brief_buffer_overflow_logs_diagnostics_and_exits_nonzero() {
        let src = r#"
            fn main() -> Int r [] w [OsConsole] {
                brief {
                    let mut big: String = "0123456789abcdef";
                    for i in 0..16 {
                        big = big + big;
                        if (i == 99) {
                            os_log(big, i);
                        }
                    }
                    os_log(big, big.len());
                }
                return 0;
            }
        "#;

        let program = parse(src);
        let (lock, bridge) = bridge_fixture();
        audit_in_memory("brief_overflow_test.aware", &program, Some(&lock), &bridge)
            .expect("brief overflow test should pass Stage 3");
        let c_code = generate_c_with_file(
            "brief_overflow_test.aware",
            &program,
            &bridge,
            TargetPlatform::LinuxX86_64,
        )
        .expect("Stage 4 codegen should succeed");

        let bin_path = std::env::temp_dir().join(format!(
            "awarec_brief_overflow_test_{}",
            std::process::id()
        ));
        compile_c_to_binary(&c_code, &bin_path, None, TargetPlatform::LinuxX86_64)
            .expect("C compilation should succeed with zero warnings");
        let run_out = Command::new(&bin_path)
            .output()
            .expect("compiled binary should execute");
        let _ = fs::remove_file(&bin_path);

        assert!(
            !run_out.status.success(),
            "expected non-zero exit on brief arena overflow"
        );
        let stderr = String::from_utf8_lossy(&run_out.stderr);
        assert!(
            stderr.contains("brief buffer overflow")
                && stderr.contains("brief_overflow_test.aware:6")
                && stderr.contains("requested")
                && stderr.contains("remaining")
                && stderr.contains("total brief capacity 65536"),
            "expected clear brief overflow diagnostic on stderr, got:\n{stderr}"
        );
    }

    #[test]
    fn compiles_and_executes_loan_file_read_write_nested_and_unwind() {
        let dir = std::env::temp_dir().join(format!(
            "awarec_loan_file_io_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // Create a >70 KiB text file (larger than the 64 KiB `brief` arena) to prove
        // `loan { ... }` dynamically sizes and frees buffers of runtime-unknown length.
        let large_path = dir.join("large_input.txt");
        let mut large_payload = String::from("HEADER_70K:");
        for _ in 0..7000 {
            large_payload.push_str("0123456789");
        }
        large_payload.push_str(":END");
        fs::write(&large_path, &large_payload).unwrap();

        let small_path = dir.join("small.txt");
        fs::write(&small_path, "42").unwrap();

        let out_lit = dir.join("out_lit.txt");
        let out_fstr = dir.join("out_fstr.txt");
        let out_brief = dir.join("out_brief.txt");
        let out_loan = dir.join("out_loan.txt");

        let src = format!(
            r#"
            comp Vault {{
                tag: Str<16>,
                count: Int,
            }}

            fn read_number_early_return(p: String) -> Int r [OsFs] w [] {{
                loan {{
                    let txt = file_read(p);
                    loan {{
                        let nested = file_read(p);
                        if (nested == txt) {{
                            return str_to_int(nested);
                        }}
                    }}
                }}
                return 0;
            }}

            fn main() -> Int r [Vault, OsFs] w [Vault, OsConsole, OsFs] {{
                // 1. Nested loan + early return unwind
                let num = read_number_early_return("{small}");
                Vault[0].count = num;

                // 2. Reading a >70 KiB file of runtime-unknown size inside `loan`, copying header to Str<16>,
                //    and writing from all four string kinds (literal, Str<N>, brief, loan).
                file_write("{out_lit}", "literal_ok");

                loan {{
                    let big = file_read("{large}");
                    Vault[0].tag = big.slice(0, 10);
                    file_write("{out_fstr}", Vault[0].tag);
                    file_write("{out_loan}", big);
                    os_log("large_len", big.len());
                }}

                brief {{
                    let bmsg = "brief_val_" + int_to_str(Vault[0].count);
                    file_write("{out_brief}", bmsg);
                }}

                // 3. Loan unwind across break, continue, and try skip fail
                let mut sum = 0;
                for i in 0..4 {{
                    loan {{
                        let s = file_read("{small}");
                        if (i == 1) {{
                            continue;
                        }}
                        if (i == 3) {{
                            break;
                        }}
                        sum += str_to_int(s);
                    }}
                }}

                try skip (Vault) {{
                    loan {{
                        let s = file_read("{small}");
                        Vault[0].count += str_to_int(s);
                        fail "abort_inside_loan";
                    }}
                }}

                os_log(Vault[0].tag, Vault[0].count + sum);
                return 0;
            }}
        "#,
            small = escape_c_string(&small_path.display().to_string()),
            large = escape_c_string(&large_path.display().to_string()),
            out_lit = escape_c_string(&out_lit.display().to_string()),
            out_fstr = escape_c_string(&out_fstr.display().to_string()),
            out_brief = escape_c_string(&out_brief.display().to_string()),
            out_loan = escape_c_string(&out_loan.display().to_string()),
        );

        let program = parse(&src);
        let (lock, bridge) = bridge_fixture();
        audit_in_memory("loan_io_test.aware", &program, Some(&lock), &bridge)
            .expect("loan + file I/O program should pass Stage 3");
        let c_code = generate_c_with_file(
            "loan_io_test.aware",
            &program,
            &bridge,
            TargetPlatform::LinuxX86_64,
        )
        .expect("Stage 4 codegen should succeed");

        // Verify deterministic push/pop and unwind helpers are emitted for loan blocks
        assert!(c_code.contains("aware_loan_push("));
        assert!(c_code.contains("aware_loan_pop("));
        assert!(c_code.contains("aware_loan_unwind_to("));

        let bin_path = dir.join("loan_io_bin");
        compile_c_to_binary(&c_code, &bin_path, None, TargetPlatform::LinuxX86_64)
            .expect("C compilation should succeed with zero warnings");
        let run_out = Command::new(&bin_path)
            .output()
            .expect("compiled binary should execute");

        assert!(
            run_out.status.success(),
            "binary failed: stderr={}",
            String::from_utf8_lossy(&run_out.stderr)
        );
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        let expected_len = large_payload.len();
        assert!(
            stdout.contains(&format!("[aware] large_len: {expected_len}")),
            "expected large_len: {expected_len}, got:\n{stdout}"
        );
        // Vault[0].count = 42 + 42 (before fail inside try skip) = 84; sum = 42 (i=0) + 42 (i=2) = 84 -> 168
        assert!(
            stdout.contains("[aware] HEADER_70K: 168"),
            "expected HEADER_70K: 168, got:\n{stdout}"
        );

        // Verify all four written files on disk
        assert_eq!(fs::read_to_string(&out_lit).unwrap(), "literal_ok");
        assert_eq!(fs::read_to_string(&out_fstr).unwrap(), "HEADER_70K");
        assert_eq!(fs::read_to_string(&out_brief).unwrap(), "brief_val_42");
        assert_eq!(fs::read_to_string(&out_loan).unwrap(), large_payload);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_read_missing_file_logs_stderr_and_exits_nonzero() {
        let missing_path = std::env::temp_dir().join(format!(
            "awarec_definitely_missing_{}.txt",
            std::process::id()
        ));
        let _ = fs::remove_file(&missing_path);

        let src = format!(
            r#"
            fn main() -> Int r [OsFs] w [OsConsole] {{
                loan {{
                    let raw = file_read("{missing}");
                    os_log("len", raw.len());
                }}
                return 0;
            }}
        "#,
            missing = escape_c_string(&missing_path.display().to_string()),
        );

        let program = parse(&src);
        let (lock, bridge) = bridge_fixture();
        audit_in_memory("missing_file_test.aware", &program, Some(&lock), &bridge)
            .expect("missing-file runtime test should pass Stage 3");
        let c_code = generate_c_with_file(
            "missing_file_test.aware",
            &program,
            &bridge,
            TargetPlatform::LinuxX86_64,
        )
        .expect("Stage 4 codegen should succeed");

        let bin_path = std::env::temp_dir().join(format!(
            "awarec_missing_file_bin_{}",
            std::process::id()
        ));
        compile_c_to_binary(&c_code, &bin_path, None, TargetPlatform::LinuxX86_64)
            .expect("C compilation should succeed with zero warnings");
        let run_out = Command::new(&bin_path)
            .output()
            .expect("compiled binary should execute");
        let _ = fs::remove_file(&bin_path);

        assert!(
            !run_out.status.success(),
            "expected non-zero exit when file_read targets a missing file"
        );
        let stderr = String::from_utf8_lossy(&run_out.stderr);
        assert!(
            stderr.contains("aware file_read error")
                && stderr.contains("missing_file_test.aware:4")
                && stderr.contains(&missing_path.display().to_string())
                && stderr.contains("No such file"),
            "expected clear file_read error diagnostic on stderr, got:\n{stderr}"
        );
    }

    #[test]
    fn compiles_and_executes_trig_byte_at_find_and_float_to_str() {
        let src = r#"
            const PI: Float = 3.141592653589793;

            fn trig_identity(theta: Float) -> Float r [] w [] {
                let s = sin(theta);
                let c = cos(theta);
                return s * s + c * c;
            }

            fn main() -> Int r [] w [OsConsole] {
                let id_val = trig_identity(1.2345);
                let sin_half_pi = sin(PI * 0.5);
                let cos_pi = cos(PI);
                let ok_trig = abs(id_val - 1.0) < 0.000001
                    && abs(sin_half_pi - 1.0) < 0.000001
                    && abs(cos_pi + 1.0) < 0.000001;
                if (ok_trig) {
                    os_log("trig_ok", 1);
                }

                // Non-allocating .byte_at() in a loop without brief
                let msg = "ABC0";
                let mut sum = 0;
                for i in 0..msg.len() {
                    sum += msg.byte_at(i);
                }
                // 'A'(65) + 'B'(66) + 'C'(67) + '0'(48) = 246
                os_log("byte_sum", sum);

                // .find() returning match index and -1 on miss
                let line = "key=value:99";
                let eq_pos = line.find("=");
                let val_pos = line.find("value");
                let miss_pos = line.find("missing");
                os_log("find_eq", eq_pos);
                os_log("find_val", val_pos);
                os_log("find_miss", miss_pos);

                // float_to_str inside brief { ... }
                brief {
                    let f1 = float_to_str(3.5);
                    let f2 = float_to_str(-0.25);
                    let combined = f1 + "," + f2;
                    os_log(combined, combined.len());
                }

                return 0;
            }
        "#;

        let program = parse(src);
        let (lock, bridge) = bridge_fixture();
        audit_in_memory("v012_intrinsics.aware", &program, Some(&lock), &bridge)
            .expect("v0.12.0 intrinsics program should pass Stage 3");
        let c_code = generate_c_with_file(
            "v012_intrinsics.aware",
            &program,
            &bridge,
            TargetPlatform::LinuxX86_64,
        )
        .expect("Stage 4 codegen should succeed");

        let bin_path = std::env::temp_dir().join(format!(
            "awarec_v012_intrinsics_{}",
            std::process::id()
        ));
        compile_c_to_binary(&c_code, &bin_path, None, TargetPlatform::LinuxX86_64)
            .expect("C compilation should succeed with zero warnings");
        let run_out = Command::new(&bin_path)
            .output()
            .expect("compiled binary should execute");
        let _ = fs::remove_file(&bin_path);

        assert!(
            run_out.status.success(),
            "binary failed: stderr={}",
            String::from_utf8_lossy(&run_out.stderr)
        );
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        assert!(stdout.contains("[aware] trig_ok: 1"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] byte_sum: 246"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] find_eq: 3"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] find_val: 4"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] find_miss: -1"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] 3.5,-0.25: 9"), "got:\n{stdout}");
    }

    #[test]
    fn negative_and_oob_string_indices_crash_loudly_with_file_and_line() {
        let (lock, bridge) = bridge_fixture();

        // 1. Passing unchecked -1 from .find() into .slice() crashes loudly with file:line
        let slice_neg_src = r#"
            fn main() -> Int r [] w [OsConsole] {
                let s = "hello";
                let idx = s.find("zzz");
                brief {
                    let sub = s.slice(idx, 3);
                    os_log(sub, 0);
                }
                return 0;
            }
        "#;
        let prog1 = parse(slice_neg_src);
        audit_in_memory("slice_neg.aware", &prog1, Some(&lock), &bridge).unwrap();
        let c1 = generate_c_with_file("slice_neg.aware", &prog1, &bridge, TargetPlatform::LinuxX86_64)
            .unwrap();
        let bin1 = std::env::temp_dir().join(format!("awarec_slice_neg_{}", std::process::id()));
        compile_c_to_binary(&c1, &bin1, None, TargetPlatform::LinuxX86_64).unwrap();
        let out1 = Command::new(&bin1).output().unwrap();
        let _ = fs::remove_file(&bin1);
        assert!(!out1.status.success(), "expected non-zero exit on negative slice index");
        let err1 = String::from_utf8_lossy(&out1.stderr);
        assert!(
            err1.contains("String.slice negative index")
                && err1.contains("slice_neg.aware:6")
                && err1.contains("start=-1"),
            "expected loud slice negative index diagnostic, got:\n{err1}"
        );

        // 2. Passing unchecked -1 from .find() into .byte_at() crashes loudly with file:line
        let byte_neg_src = r#"
            fn main() -> Int r [] w [OsConsole] {
                let s = "hello";
                let idx = s.find("zzz");
                let b = s.byte_at(idx);
                os_log("byte", b);
                return 0;
            }
        "#;
        let prog2 = parse(byte_neg_src);
        audit_in_memory("byte_neg.aware", &prog2, Some(&lock), &bridge).unwrap();
        let c2 = generate_c_with_file("byte_neg.aware", &prog2, &bridge, TargetPlatform::LinuxX86_64)
            .unwrap();
        let bin2 = std::env::temp_dir().join(format!("awarec_byte_neg_{}", std::process::id()));
        compile_c_to_binary(&c2, &bin2, None, TargetPlatform::LinuxX86_64).unwrap();
        let out2 = Command::new(&bin2).output().unwrap();
        let _ = fs::remove_file(&bin2);
        assert!(!out2.status.success(), "expected non-zero exit on negative byte_at index");
        let err2 = String::from_utf8_lossy(&out2.stderr);
        assert!(
            err2.contains("String.byte_at out of bounds")
                && err2.contains("byte_neg.aware:5")
                && err2.contains("index=-1"),
            "expected loud byte_at negative index diagnostic, got:\n{err2}"
        );

        // 3. Passing out-of-bounds positive index into .byte_at() crashes loudly with file:line
        let byte_oob_src = r#"
            fn main() -> Int r [] w [OsConsole] {
                let s = "hi";
                let b = s.byte_at(2);
                os_log("byte", b);
                return 0;
            }
        "#;
        let prog3 = parse(byte_oob_src);
        audit_in_memory("byte_oob.aware", &prog3, Some(&lock), &bridge).unwrap();
        let c3 = generate_c_with_file("byte_oob.aware", &prog3, &bridge, TargetPlatform::LinuxX86_64)
            .unwrap();
        let bin3 = std::env::temp_dir().join(format!("awarec_byte_oob_{}", std::process::id()));
        compile_c_to_binary(&c3, &bin3, None, TargetPlatform::LinuxX86_64).unwrap();
        let out3 = Command::new(&bin3).output().unwrap();
        let _ = fs::remove_file(&bin3);
        assert!(!out3.status.success(), "expected non-zero exit on OOB byte_at index");
        let err3 = String::from_utf8_lossy(&out3.stderr);
        assert!(
            err3.contains("String.byte_at out of bounds")
                && err3.contains("byte_oob.aware:4")
                && err3.contains("index=2")
                && err3.contains("len=2"),
            "expected loud byte_at OOB diagnostic, got:\n{err3}"
        );
    }

    #[test]
    fn sdl3_bridge_has_no_dup_aware_str_hidden_heap_allocs() {
        let bridge_c = include_str!("../os_bridge/sdl3_bridge.c");
        assert!(
            !bridge_c.contains("dup_aware_str"),
            "os_bridge/sdl3_bridge.c must not use dup_aware_str heap allocations"
        );
        let draw_text_start = bridge_c
            .find("void aware_sdl_display_draw_text(")
            .expect("aware_sdl_display_draw_text should exist");
        let draw_text_end = bridge_c[draw_text_start..]
            .find("void aware_sdl_display_present(")
            .expect("aware_sdl_display_present should follow");
        let draw_text_body = &bridge_c[draw_text_start..draw_text_start + draw_text_end];
        assert!(
            !draw_text_body.contains("malloc") && !draw_text_body.contains("free("),
            "aware_sdl_display_draw_text must not allocate on the heap:\n{draw_text_body}"
        );
    }

    #[test]
    fn compiles_and_executes_contextual_r_w_find_from_and_float_to_str_fixed() {
        let dir = std::env::temp_dir().join(format!(
            "awarec_v0121_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let out_file = dir.join("hud.txt");

        let src = format!(
            r#"
            struct Rgb {{ r: Int, g: Int, b: Int }}
            struct Rect {{ w: Int, h: Int }}

            fn render_hud(r: Int, w: Int) -> Int r [OsFs] w [OsFs, OsConsole] {{
                let col = Rgb {{ r: r, g: 128, b: 64 }};
                let rect = Rect {{ w: w, h: 480 }};
                os_log("rgb_r", col.r);
                os_log("rect_w", rect.w);

                // Repeated matches via .find_from() without brief allocation
                let hay = "ab_ab_ab";
                let p0 = hay.find_from("ab", 0);
                let p1 = hay.find_from("ab", p0 + 1);
                let p2 = hay.find_from("ab", p1 + 1);
                let p3 = hay.find_from("ab", p2 + 1);
                let p_end = hay.find_from("ab", hay.len());
                os_log("f0", p0);
                os_log("f1", p1);
                os_log("f2", p2);
                os_log("f3", p3);
                os_log("fend", p_end);

                // float_to_str_fixed inside brief
                brief {{
                    let a = float_to_str_fixed(59.94, 2);
                    let b = float_to_str_fixed(60.0, 2);
                    let c = float_to_str_fixed(3.14159, 0);
                    let hud = a + "|" + b + "|" + c;
                    file_write("{out_file}", hud);
                    os_log(hud, hud.len());
                }}

                loan {{
                    let loaded = file_read("{out_file}");
                    return col.r + col.g + col.b + rect.w + rect.h + loaded.len();
                }}
                return 0;
            }}

            fn main() -> Int r [OsFs] w [OsFs, OsConsole] {{
                let r = 200;
                let w = 640;
                let sum = render_hud(r, w);
                os_log("total", sum);
                return 0;
            }}
        "#,
            out_file = escape_c_string(&out_file.display().to_string()),
        );

        let program = parse(&src);
        let (lock, bridge) = bridge_fixture();
        audit_in_memory("v0121_full.aware", &program, Some(&lock), &bridge)
            .expect("v0.12.1 full program should pass Stage 3");
        let c_code = generate_c_with_file(
            "v0121_full.aware",
            &program,
            &bridge,
            TargetPlatform::LinuxX86_64,
        )
        .expect("Stage 4 codegen should succeed");

        let bin_path = dir.join("v0121_bin");
        compile_c_to_binary(&c_code, &bin_path, None, TargetPlatform::LinuxX86_64)
            .expect("C compilation should succeed with zero warnings");
        let run_out = Command::new(&bin_path)
            .output()
            .expect("compiled binary should execute");

        assert!(
            run_out.status.success(),
            "binary failed: stderr={}",
            String::from_utf8_lossy(&run_out.stderr)
        );
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        assert!(stdout.contains("[aware] rgb_r: 200"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] rect_w: 640"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] f0: 0"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] f1: 3"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] f2: 6"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] f3: -1"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] fend: -1"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] 59.94|60.00|3: 13"), "got:\n{stdout}");
        assert_eq!(fs::read_to_string(&out_file).unwrap(), "59.94|60.00|3");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_from_invalid_start_crashes_loudly_with_file_and_line() {
        let (lock, bridge) = bridge_fixture();

        // 1. Negative start crashes loudly with file:line
        let neg_src = r#"
            fn main() -> Int r [] w [OsConsole] {
                let s = "hello";
                let idx = s.find_from("e", -1);
                os_log("idx", idx);
                return 0;
            }
        "#;
        let prog1 = parse(neg_src);
        audit_in_memory("find_from_neg.aware", &prog1, Some(&lock), &bridge).unwrap();
        let c1 = generate_c_with_file("find_from_neg.aware", &prog1, &bridge, TargetPlatform::LinuxX86_64)
            .unwrap();
        let bin1 = std::env::temp_dir().join(format!("awarec_ff_neg_{}", std::process::id()));
        compile_c_to_binary(&c1, &bin1, None, TargetPlatform::LinuxX86_64).unwrap();
        let out1 = Command::new(&bin1).output().unwrap();
        let _ = fs::remove_file(&bin1);
        assert!(!out1.status.success(), "expected non-zero exit on negative find_from start");
        let err1 = String::from_utf8_lossy(&out1.stderr);
        assert!(
            err1.contains("String.find_from out of bounds")
                && err1.contains("find_from_neg.aware:4")
                && err1.contains("start=-1")
                && err1.contains("len=5"),
            "expected loud find_from negative start diagnostic, got:\n{err1}"
        );

        // 2. Out-of-bounds start > len crashes loudly with file:line
        let oob_src = r#"
            fn main() -> Int r [] w [OsConsole] {
                let s = "hello";
                let idx = s.find_from("e", 6);
                os_log("idx", idx);
                return 0;
            }
        "#;
        let prog2 = parse(oob_src);
        audit_in_memory("find_from_oob.aware", &prog2, Some(&lock), &bridge).unwrap();
        let c2 = generate_c_with_file("find_from_oob.aware", &prog2, &bridge, TargetPlatform::LinuxX86_64)
            .unwrap();
        let bin2 = std::env::temp_dir().join(format!("awarec_ff_oob_{}", std::process::id()));
        compile_c_to_binary(&c2, &bin2, None, TargetPlatform::LinuxX86_64).unwrap();
        let out2 = Command::new(&bin2).output().unwrap();
        let _ = fs::remove_file(&bin2);
        assert!(!out2.status.success(), "expected non-zero exit on OOB find_from start");
        let err2 = String::from_utf8_lossy(&out2.stderr);
        assert!(
            err2.contains("String.find_from out of bounds")
                && err2.contains("find_from_oob.aware:4")
                && err2.contains("start=6")
                && err2.contains("len=5"),
            "expected loud find_from OOB start diagnostic, got:\n{err2}"
        );
    }

    #[test]
    fn compiles_and_executes_file_write_bytes_with_embedded_nulls_and_bounds_crash() {
        let dir = std::env::temp_dir().join(format!(
            "awarec_file_write_bytes_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let fixed_bin = dir.join("fixed_nulls.bin");
        let list_bin = dir.join("list_nulls.bin");
        let (lock, bridge) = bridge_fixture();

        // 1. Write embedded 0x00 and 0xFF bytes from both [Int; 6] and List<Int>
        let ok_src = format!(
            r#"
            fn main() -> Int r [] w [OsFs] {{
                let fixed: [Int; 6] = [0, 65, 0, 255, 13, 10];
                file_write_bytes("{fixed_bin}", fixed);

                let dyn_bytes: List<Int> = List.new();
                dyn_bytes.push(0);
                dyn_bytes.push(0);
                dyn_bytes.push(42);
                dyn_bytes.push(255);
                dyn_bytes.push(0);
                file_write_bytes("{list_bin}", dyn_bytes);
                return 0;
            }}
        "#,
            fixed_bin = escape_c_string(&fixed_bin.display().to_string()),
            list_bin = escape_c_string(&list_bin.display().to_string()),
        );
        let prog = parse(&ok_src);
        audit_in_memory("write_bytes_ok.aware", &prog, Some(&lock), &bridge)
            .expect("valid file_write_bytes should pass Stage 3");
        let c_code = generate_c_with_file(
            "write_bytes_ok.aware",
            &prog,
            &bridge,
            TargetPlatform::LinuxX86_64,
        )
        .expect("Stage 4 codegen should succeed");
        let bin_ok = dir.join("write_bytes_ok");
        compile_c_to_binary(&c_code, &bin_ok, None, TargetPlatform::LinuxX86_64)
            .expect("C compilation should succeed with zero warnings");
        let run_ok = Command::new(&bin_ok).output().unwrap();
        assert!(
            run_ok.status.success(),
            "binary failed: stderr={}",
            String::from_utf8_lossy(&run_ok.stderr)
        );
        assert_eq!(
            fs::read(&fixed_bin).unwrap(),
            vec![0x00u8, 0x41u8, 0x00u8, 0xFFu8, 0x0Du8, 0x0Au8],
            "fixed array binary output must preserve embedded 0x00 bytes"
        );
        assert_eq!(
            fs::read(&list_bin).unwrap(),
            vec![0x00u8, 0x00u8, 0x2Au8, 0xFFu8, 0x00u8],
            "List<Int> binary output must preserve embedded 0x00 bytes"
        );

        // 2. Out-of-range negative byte (-1) crashes loudly with file:line
        let neg_path = dir.join("neg.bin");
        let neg_src = format!(
            r#"
            fn main() -> Int r [] w [OsFs] {{
                let bad: [Int; 3] = [10, -1, 20];
                file_write_bytes("{neg_path}", bad);
                return 0;
            }}
        "#,
            neg_path = escape_c_string(&neg_path.display().to_string()),
        );
        let prog_neg = parse(&neg_src);
        audit_in_memory("write_bytes_neg.aware", &prog_neg, Some(&lock), &bridge).unwrap();
        let c_neg = generate_c_with_file(
            "write_bytes_neg.aware",
            &prog_neg,
            &bridge,
            TargetPlatform::LinuxX86_64,
        )
        .unwrap();
        let bin_neg = dir.join("write_bytes_neg");
        compile_c_to_binary(&c_neg, &bin_neg, None, TargetPlatform::LinuxX86_64).unwrap();
        let out_neg = Command::new(&bin_neg).output().unwrap();
        assert!(!out_neg.status.success(), "expected non-zero exit on byte -1");
        let err_neg = String::from_utf8_lossy(&out_neg.stderr);
        assert!(
            err_neg.contains("file_write_bytes bounds error")
                && err_neg.contains("write_bytes_neg.aware:4")
                && err_neg.contains("index 1")
                && err_neg.contains("-1"),
            "expected loud bounds error for -1, got:\n{err_neg}"
        );

        // 3. Out-of-range high byte (256) crashes loudly with file:line
        let hi_path = dir.join("hi.bin");
        let hi_src = format!(
            r#"
            fn main() -> Int r [] w [OsFs] {{
                let bad: List<Int> = List.new();
                bad.push(0);
                bad.push(256);
                file_write_bytes("{hi_path}", bad);
                return 0;
            }}
        "#,
            hi_path = escape_c_string(&hi_path.display().to_string()),
        );
        let prog_hi = parse(&hi_src);
        audit_in_memory("write_bytes_hi.aware", &prog_hi, Some(&lock), &bridge).unwrap();
        let c_hi = generate_c_with_file(
            "write_bytes_hi.aware",
            &prog_hi,
            &bridge,
            TargetPlatform::LinuxX86_64,
        )
        .unwrap();
        let bin_hi = dir.join("write_bytes_hi");
        compile_c_to_binary(&c_hi, &bin_hi, None, TargetPlatform::LinuxX86_64).unwrap();
        let out_hi = Command::new(&bin_hi).output().unwrap();
        assert!(!out_hi.status.success(), "expected non-zero exit on byte 256");
        let err_hi = String::from_utf8_lossy(&out_hi.stderr);
        assert!(
            err_hi.contains("file_write_bytes bounds error")
                && err_hi.contains("write_bytes_hi.aware:6")
                && err_hi.contains("index 1")
                && err_hi.contains("256"),
            "expected loud bounds error for 256, got:\n{err_hi}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sdl3_display_draw_line_and_headless_present_compile_and_run_uncapped() {
        let project_root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let cc = match find_c_compiler(TargetPlatform::LinuxX86_64) {
            Ok(c) => c,
            Err(_) => return,
        };
        if check_sdl3_available(
            &cc,
            TargetPlatform::LinuxX86_64,
            &[project_root.join("os_bridge")],
            &["-lSDL3".to_string()],
        )
        .is_err()
        {
            // Skip linking if SDL3 dev package isn't installed in this environment.
            return;
        }

        let dir = std::env::temp_dir().join(format!(
            "awarec_sdl3_line_headless_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("os_bridge")).unwrap();
        fs::write(
            dir.join("os_bridge/io.aware"),
            include_str!("../os_bridge/io.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/fs.aware"),
            include_str!("../os_bridge/fs.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/proc.aware"),
            include_str!("../os_bridge/proc.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/sdl3.aware"),
            include_str!("../os_bridge/sdl3.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/sdl3_bridge.h"),
            include_str!("../os_bridge/sdl3_bridge.h"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/sdl3_bridge.c"),
            include_str!("../os_bridge/sdl3_bridge.c"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/gfx3d.aware"),
            include_str!("../os_bridge/gfx3d.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/audio.aware"),
            include_str!("../os_bridge/audio.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/net.aware"),
            include_str!("../os_bridge/net.aware"),
        )
        .unwrap();
        fs::write(dir.join("bridge.lock"), include_str!("../bridge.lock")).unwrap();

        let main_path = dir.join("main.aware");
        let src = r#"
            import "os_bridge/sdl3.aware";

            fn main() -> Int r [Input] w [Display] {
                let ok = display_open("Line Soak", 320, 200);
                if (ok == 0) {
                    return 1;
                }
                for i in 0..300 {
                    let quit = input_poll();
                    if (quit == 1) {
                        break;
                    }
                    display_clear(0, 0, 0);
                    display_draw_line(0, 0, i, 199, 255, 128, 64);
                    display_present();
                }
                display_close();
                return 0;
            }
        "#;
        fs::write(&main_path, src).unwrap();

        let audited = crate::audit::audit_project_file(&main_path, &parse(src))
            .expect("SDL3 display_draw_line program should pass Stage 3");
        let c_code = generate_c_with_file(
            "main.aware",
            &audited.merged_program,
            &audited.bridge_modules,
            TargetPlatform::LinuxX86_64,
        )
        .expect("Stage 4 codegen should succeed");

        let bin_path = dir.join("line_soak");
        let run_opts = BuildOptions {
            extra_c_sources: vec![dir.join("os_bridge/sdl3_bridge.c")],
            extra_include_dirs: vec![dir.join("os_bridge")],
            extra_link_flags: vec!["-lSDL3".to_string()],
            requires_sdl3: true,
            ..Default::default()
        };
        compile_c_to_binary_with_options(
            &c_code,
            &bin_path,
            None,
            TargetPlatform::LinuxX86_64,
            &run_opts,
        )
        .expect("SDL3 display_draw_line build should compile cleanly with zero C11 warnings");

        let start = std::time::Instant::now();
        let run_out = Command::new(&bin_path)
            .env("SDL_VIDEODRIVER", "dummy")
            .output()
            .expect("headless SDL3 binary should execute");
        let elapsed = start.elapsed();
        let _ = fs::remove_dir_all(&dir);

        assert!(
            run_out.status.success(),
            "headless SDL3 run failed: stderr={}",
            String::from_utf8_lossy(&run_out.stderr)
        );
        // 300 frames with 16ms sleep would take ~4.8s; uncapped under dummy driver should be << 2s
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "expected uncapped headless soak under SDL_VIDEODRIVER=dummy, took {elapsed:?}"
        );
    }

    #[test]
    fn sdl3_display_draw_filled_triangle_compiles_cleanly_and_runs_headless() {
        let project_root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let cc = match find_c_compiler(TargetPlatform::LinuxX86_64) {
            Ok(c) => c,
            Err(_) => return,
        };
        if check_sdl3_available(
            &cc,
            TargetPlatform::LinuxX86_64,
            &[project_root.join("os_bridge")],
            &["-lSDL3".to_string()],
        )
        .is_err()
        {
            return;
        }

        let dir = std::env::temp_dir().join(format!(
            "awarec_sdl3_triangle_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("os_bridge")).unwrap();
        fs::write(dir.join("os_bridge/io.aware"), include_str!("../os_bridge/io.aware")).unwrap();
        fs::write(dir.join("os_bridge/fs.aware"), include_str!("../os_bridge/fs.aware")).unwrap();
        fs::write(
            dir.join("os_bridge/proc.aware"),
            include_str!("../os_bridge/proc.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/sdl3.aware"),
            include_str!("../os_bridge/sdl3.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/sdl3_bridge.h"),
            include_str!("../os_bridge/sdl3_bridge.h"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/sdl3_bridge.c"),
            include_str!("../os_bridge/sdl3_bridge.c"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/gfx3d.aware"),
            include_str!("../os_bridge/gfx3d.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/audio.aware"),
            include_str!("../os_bridge/audio.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/net.aware"),
            include_str!("../os_bridge/net.aware"),
        )
        .unwrap();
        fs::write(dir.join("bridge.lock"), include_str!("../bridge.lock")).unwrap();

        let main_path = dir.join("main.aware");
        let src = r#"
            import "os_bridge/sdl3.aware";

            fn main() -> Int r [Input] w [Display] {
                let ok = display_open("Triangle 3D", 320, 200);
                if (ok == 0) {
                    return 1;
                }
                for i in 0..10 {
                    let quit = input_poll();
                    if (quit == 1) {
                        break;
                    }
                    display_clear(10, 12, 20);
                    // Opaque triangle
                    display_draw_filled_triangle(160, 20, 40 + i, 180, 280 - i, 180, 220, 80, 60, 255);
                    // Translucent alpha-blended triangle
                    display_draw_filled_triangle(100, 40, 220, 40, 160, 160, 60, 180, 255, 160);
                    display_present();
                }
                display_close();
                return 0;
            }
        "#;
        fs::write(&main_path, src).unwrap();

        let audited = crate::audit::audit_project_file(&main_path, &parse(src))
            .expect("display_draw_filled_triangle program should pass Stage 3");
        let c_code = generate_c_with_files(
            "main.aware",
            &audited.fn_source_files,
            &audited.merged_program,
            &audited.bridge_modules,
            TargetPlatform::LinuxX86_64,
        )
        .expect("Stage 4 codegen should succeed");

        let bin_path = dir.join("tri_test");
        let run_opts = BuildOptions {
            extra_c_sources: vec![dir.join("os_bridge/sdl3_bridge.c")],
            extra_include_dirs: vec![dir.join("os_bridge")],
            extra_link_flags: vec!["-lSDL3".to_string(), "-Werror".to_string()],
            requires_sdl3: true,
            ..Default::default()
        };
        compile_c_to_binary_with_options(
            &c_code,
            &bin_path,
            None,
            TargetPlatform::LinuxX86_64,
            &run_opts,
        )
        .expect("SDL3 display_draw_filled_triangle build must compile with zero C11 warnings (-Werror)");

        let run_out = Command::new(&bin_path)
            .env("SDL_VIDEODRIVER", "dummy")
            .output()
            .expect("headless triangle binary should execute");
        let _ = fs::remove_dir_all(&dir);
        assert!(
            run_out.status.success(),
            "headless triangle run failed: stderr={}",
            String::from_utf8_lossy(&run_out.stderr)
        );
    }

    #[test]
    fn exhaustive_match_no_return_warning_and_cross_file_runtime_crash_file_line() {
        let dir = std::env::temp_dir().join(format!(
            "awarec_v014_match_xfile_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("game")).unwrap();
        fs::create_dir_all(dir.join("os_bridge")).unwrap();
        fs::write(dir.join("os_bridge/io.aware"), include_str!("../os_bridge/io.aware")).unwrap();
        fs::write(dir.join("os_bridge/fs.aware"), include_str!("../os_bridge/fs.aware")).unwrap();
        fs::write(
            dir.join("os_bridge/proc.aware"),
            include_str!("../os_bridge/proc.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/sdl3.aware"),
            include_str!("../os_bridge/sdl3.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/gfx3d.aware"),
            include_str!("../os_bridge/gfx3d.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/audio.aware"),
            include_str!("../os_bridge/audio.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/net.aware"),
            include_str!("../os_bridge/net.aware"),
        )
        .unwrap();
        fs::write(dir.join("bridge.lock"), include_str!("../bridge.lock")).unwrap();

        // Line 10 triggers a runtime byte_at(-1) crash inside game/synth.aware
        fs::write(
            dir.join("game/synth.aware"),
            "enum Mode { A, B, C(Int) }\n\
             fn score(m: Mode) -> Int r [] w [] {\n\
                 match m {\n\
                     Mode::A => { return 10; },\n\
                     Mode::B => { return 20; },\n\
                     Mode::C(v) => { return v; },\n\
                 }\n\
             }\n\
             fn trigger_oob() -> Int r [] w [] {\n\
                 let s = \"hi\";\n\
                 return s.byte_at(-1);\n\
             }\n",
        )
        .unwrap();

        let main_path = dir.join("main.aware");
        let main_src = r#"
            import "game/synth.aware";
            import "os_bridge/io.aware";

            fn main() -> Int r [] w [OsConsole] {
                let total = synth::score(synth::Mode::A)
                    + synth::score(synth::Mode::B)
                    + synth::score(synth::Mode::C(5));
                os_log("match_sum", total);
                let bad = synth::trigger_oob();
                os_log("unreachable", bad);
                return 0;
            }
        "#;
        fs::write(&main_path, main_src).unwrap();

        let audited = crate::audit::audit_project_file(&main_path, &parse(main_src))
            .expect("cross-file exhaustive match project should pass Stage 3");
        let c_code = generate_c_with_files(
            "main.aware",
            &audited.fn_source_files,
            &audited.merged_program,
            &audited.bridge_modules,
            TargetPlatform::LinuxX86_64,
        )
        .expect("Stage 4 codegen should succeed");

        assert!(c_code.contains("default:\n"));
        assert!(c_code.contains("aware_unreachable();"));

        let bin_path = dir.join("xfile_app");
        let opts = BuildOptions {
            extra_link_flags: vec!["-Werror=return-type".to_string()],
            ..Default::default()
        };
        compile_c_to_binary_with_options(
            &c_code,
            &bin_path,
            None,
            TargetPlatform::LinuxX86_64,
            &opts,
        )
        .expect("exhaustive match returning in every arm must compile with zero -Wreturn-type warnings");

        let run_out = Command::new(&bin_path).output().unwrap();
        let _ = fs::remove_dir_all(&dir);

        assert!(!run_out.status.success(), "expected non-zero exit from byte_at(-1)");
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        assert!(stdout.contains("[aware] match_sum: 35"), "got:\n{stdout}");
        let stderr = String::from_utf8_lossy(&run_out.stderr);
        assert!(
            stderr.contains("game/synth.aware:11") && !stderr.contains("main.aware"),
            "expected runtime crash to report actual imported file 'game/synth.aware:11', got:\n{stderr}"
        );
    }

    #[test]
    fn compiles_and_executes_in_and_inout_large_struct_and_array_params_zero_warnings() {
        let src = r#"
            const BIG_N: Int = 256;

            struct Mesh {
                xs: [Float; BIG_N],
                count: Int,
            }

            struct FrameBuf {
                tris: [Int; BIG_N],
                drawn: Int,
            }

            fn project_tri(in mesh: Mesh, idx: Int) -> Int r [] w [] {
                return (mesh.xs[idx] as Int) + mesh.count;
            }

            fn fill_slot(inout slots: [Int; BIG_N], idx: Int, val: Int) -> Void r [] w [] {
                slots[idx] = val;
            }

            fn build_frame(in mesh: Mesh, inout frame: FrameBuf) -> Void r [] w [] {
                for i in 0..4 {
                    let p = project_tri(mesh, i);
                    fill_slot(frame.tris, i, p);
                    frame.drawn += 1;
                }
            }

            fn main() -> Int r [] w [OsConsole] {
                let mut mesh = Mesh { xs: [0.0; BIG_N], count: 100 };
                mesh.xs[0] = 10.0;
                mesh.xs[1] = 20.0;
                mesh.xs[2] = 30.0;
                mesh.xs[3] = 40.0;

                let mut frame = FrameBuf { tris: [0; BIG_N], drawn: 0 };
                build_frame(mesh, frame);

                let sum = frame.tris[0] + frame.tris[1] + frame.tris[2] + frame.tris[3];
                os_log("drawn", frame.drawn);
                os_log("sum", sum);
                return 0;
            }
        "#;

        let program = parse(src);
        let (lock, bridge) = bridge_fixture();
        audit_in_memory("ref_params.aware", &program, Some(&lock), &bridge)
            .expect("in/inout large struct & array program should pass Stage 3");
        let c_code = generate_c_with_file(
            "ref_params.aware",
            &program,
            &bridge,
            TargetPlatform::LinuxX86_64,
        )
        .expect("Stage 4 codegen should succeed");

        // Verify C11 emits `const T *` for `in` and `T *` for `inout` (zero value copies!)
        assert!(
            c_code.contains("const AwareStruct_Mesh *aware_v_mesh"),
            "expected const pointer param for 'in mesh', got:\n{c_code}"
        );
        assert!(
            c_code.contains("AwareStruct_FrameBuf *aware_v_frame"),
            "expected mutable pointer param for 'inout frame', got:\n{c_code}"
        );
        assert!(
            c_code.contains("AwareArray_Int_256 *aware_v_slots"),
            "expected mutable pointer param for 'inout slots', got:\n{c_code}"
        );

        let bin_path = std::env::temp_dir().join(format!(
            "awarec_ref_params_{}",
            std::process::id()
        ));
        let opts = BuildOptions {
            extra_link_flags: vec!["-Werror".to_string()],
            ..Default::default()
        };
        compile_c_to_binary_with_options(
            &c_code,
            &bin_path,
            None,
            TargetPlatform::LinuxX86_64,
            &opts,
        )
        .expect("in/inout generated C11 must compile with zero warnings (-Werror)");

        let run_out = Command::new(&bin_path).output().unwrap();
        let _ = fs::remove_file(&bin_path);
        assert!(
            run_out.status.success(),
            "binary failed: stderr={}",
            String::from_utf8_lossy(&run_out.stderr)
        );
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        assert!(stdout.contains("[aware] drawn: 4"), "got:\n{stdout}");
        // (10+100) + (20+100) + (30+100) + (40+100) = 500
        assert!(stdout.contains("[aware] sum: 500"), "got:\n{stdout}");
    }

    #[test]
    fn sdl3_bridge_caches_blend_mode_state() {
        let bridge_c = include_str!("../os_bridge/sdl3_bridge.c");
        assert!(bridge_c.contains("static SDL_BlendMode g_blend_mode"));
        assert!(bridge_c.contains("set_blend_mode_cached("));
        let tri_start = bridge_c
            .find("void aware_sdl_display_draw_filled_triangle(")
            .expect("aware_sdl_display_draw_filled_triangle should exist");
        let tri_end = bridge_c[tri_start..]
            .find("int64_t aware_sdl_display_load_bmp(")
            .expect("load_bmp should follow");
        let tri_body = &bridge_c[tri_start..tri_start + tri_end];
        assert!(
            tri_body.contains("set_blend_mode_cached(")
                && !tri_body.contains("SDL_SetRenderDrawBlendMode("),
            "display_draw_filled_triangle must use cached blend mode helper:\n{tri_body}"
        );
    }

    #[test]
    fn compiles_and_executes_length_generic_slices_zero_warnings() {
        let src = r#"
            struct Vec2 {
                x: Float,
                y: Float,
            }

            fn sort_ints(inout xs: [Int]) -> Void r [] w [] {
                for i in 0..xs.len() {
                    for j in (i + 1)..xs.len() {
                        if (xs[j] < xs[i]) {
                            let tmp = xs[i];
                            xs[i] = xs[j];
                            xs[j] = tmp;
                        }
                    }
                }
            }

            fn sum_ints(in xs: [Int]) -> Int r [] w [] {
                let mut total = 0;
                for i in 0..xs.len() {
                    total += xs[i];
                }
                return total;
            }

            fn sort_and_total(inout xs: [Int]) -> Int r [] w [] {
                sort_ints(xs);
                return sum_ints(xs);
            }

            fn translate_pts(inout pts: [Vec2], dx: Float) -> Void r [] w [] {
                for i in 0..pts.len() {
                    pts[i].x += dx;
                }
            }

            fn main() -> Int r [] w [OsConsole] {
                let mut small = [40, 10, 30, 20];
                let mut big = [16, 15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1];
                let s_sum = sort_and_total(small);
                let b_sum = sort_and_total(big);
                let lit_sum = sum_ints([5, 10, 15]);
                let mut pts = [Vec2 { x: 1.0, y: 2.0 }, Vec2 { x: 3.0, y: 4.0 }];
                translate_pts(pts, 10.0);
                os_log("small_first", small[0]);
                os_log("small_last", small[3]);
                os_log("small_sum", s_sum);
                os_log("big_first", big[0]);
                os_log("big_last", big[15]);
                os_log("big_sum", b_sum);
                os_log("lit_sum", lit_sum);
                os_log("pt0_x", pts[0].x as Int);
                os_log("pt0_y", pts[0].y as Int);
                os_log("pt1_x", pts[1].x as Int);
                return 0;
            }
        "#;

        let program = parse(src);
        let (lock, bridge) = bridge_fixture();
        audit_in_memory("slices.aware", &program, Some(&lock), &bridge)
            .expect("length-generic slice program should pass Stage 3");
        let c_code = generate_c_with_file(
            "slices.aware",
            &program,
            &bridge,
            TargetPlatform::LinuxX86_64,
        )
        .expect("Stage 4 codegen should succeed");

        assert!(
            c_code.contains("typedef struct {\n    const int64_t *ptr;\n    int64_t len;\n} AwareConstSlice_Int;"),
            "expected AwareConstSlice_Int fat pointer struct, got:\n{c_code}"
        );
        assert!(
            c_code.contains("typedef struct {\n    int64_t *ptr;\n    int64_t len;\n} AwareSlice_Int;"),
            "expected AwareSlice_Int fat pointer struct, got:\n{c_code}"
        );

        let bin_path = std::env::temp_dir().join(format!(
            "awarec_slices_{}",
            std::process::id()
        ));
        let opts = BuildOptions {
            extra_link_flags: vec!["-Werror".to_string()],
            ..Default::default()
        };
        compile_c_to_binary_with_options(
            &c_code,
            &bin_path,
            None,
            TargetPlatform::LinuxX86_64,
            &opts,
        )
        .expect("slice C11 codegen must compile with zero warnings (-Werror)");

        let run_out = Command::new(&bin_path).output().unwrap();
        let _ = fs::remove_file(&bin_path);
        assert!(
            run_out.status.success(),
            "binary failed: stderr={}",
            String::from_utf8_lossy(&run_out.stderr)
        );
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        assert!(stdout.contains("[aware] small_first: 10"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] small_last: 40"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] small_sum: 100"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] big_first: 1"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] big_last: 16"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] big_sum: 136"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] lit_sum: 30"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] pt0_x: 11"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] pt0_y: 2"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] pt1_x: 13"), "got:\n{stdout}");
    }

    #[test]
    fn slice_out_of_bounds_traps_loudly_at_runtime() {
        let src = r#"
            fn peek_at(in xs: [Int], idx: Int) -> Int r [] w [] {
                return xs[idx];
            }

            fn main() -> Int r [] w [] {
                let arr = [10, 20, 30, 40];
                return peek_at(arr, 4);
            }
        "#;

        let program = parse(src);
        audit_in_memory("slice_oob.aware", &program, None, &[])
            .expect("slice OOB runtime test program should pass Stage 3");
        let c_code = generate_c_with_file(
            "slice_oob.aware",
            &program,
            &[],
            TargetPlatform::LinuxX86_64,
        )
        .expect("Stage 4 codegen should succeed");

        let bin_path = std::env::temp_dir().join(format!(
            "awarec_slice_oob_{}",
            std::process::id()
        ));
        let opts = BuildOptions {
            extra_link_flags: vec!["-Werror".to_string()],
            ..Default::default()
        };
        compile_c_to_binary_with_options(
            &c_code,
            &bin_path,
            None,
            TargetPlatform::LinuxX86_64,
            &opts,
        )
        .expect("slice OOB C11 codegen must compile cleanly");

        let run_out = Command::new(&bin_path).output().unwrap();
        let _ = fs::remove_file(&bin_path);
        assert!(
            !run_out.status.success(),
            "out-of-bounds slice index must exit non-zero"
        );
        let stderr = String::from_utf8_lossy(&run_out.stderr);
        assert!(
            stderr.contains("slice index out of bounds")
                && stderr.contains("slice_oob.aware:")
                && stderr.contains("index=4")
                && stderr.contains("len=4"),
            "expected loud slice OOB diagnostic with file:line, got:\n{stderr}"
        );
    }

    #[test]
    fn sdl3_batched_triangles_compile_cleanly_and_run_headless() {
        let project_root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let cc = match find_c_compiler(TargetPlatform::LinuxX86_64) {
            Ok(c) => c,
            Err(_) => return,
        };
        if check_sdl3_available(
            &cc,
            TargetPlatform::LinuxX86_64,
            &[project_root.join("os_bridge")],
            &["-lSDL3".to_string()],
        )
        .is_err()
        {
            return;
        }

        let dir = std::env::temp_dir().join(format!(
            "awarec_sdl3_tri_batch_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("os_bridge")).unwrap();
        fs::write(
            dir.join("os_bridge/io.aware"),
            include_str!("../os_bridge/io.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/fs.aware"),
            include_str!("../os_bridge/fs.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/proc.aware"),
            include_str!("../os_bridge/proc.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/sdl3.aware"),
            include_str!("../os_bridge/sdl3.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/sdl3_bridge.h"),
            include_str!("../os_bridge/sdl3_bridge.h"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/sdl3_bridge.c"),
            include_str!("../os_bridge/sdl3_bridge.c"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/gfx3d.aware"),
            include_str!("../os_bridge/gfx3d.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/audio.aware"),
            include_str!("../os_bridge/audio.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/net.aware"),
            include_str!("../os_bridge/net.aware"),
        )
        .unwrap();
        fs::write(dir.join("bridge.lock"), include_str!("../bridge.lock")).unwrap();

        let main_path = dir.join("main.aware");
        let src = r#"
            import "os_bridge/sdl3.aware";

            fn main() -> Int r [Input] w [Display] {
                let ok = display_open("Triangle Batch Test", 320, 200);
                if (ok == 0) {
                    return 1;
                }
                for frame in 0..5 {
                    let quit = input_poll();
                    if (quit == 1) {
                        break;
                    }
                    display_clear(10, 12, 18);
                    display_begin_triangles();
                    for i in 0..64 {
                        let x = (i * 4) + frame;
                        display_push_triangle(x, 20, x + 20, 80, x - 10, 80, 220, 120, 60, 255);
                    }
                    for j in 0..16 {
                        let x = j * 16;
                        display_push_triangle(x, 100, x + 30, 160, x, 160, 60, 180, 255, 140);
                    }
                    display_flush_triangles();
                    // Verify legacy single-triangle API remains backwards compatible.
                    display_draw_filled_triangle(10, 10, 30, 10, 20, 30, 255, 255, 255, 255);
                    display_present();
                }
                display_close();
                return 0;
            }
        "#;
        fs::write(&main_path, src).unwrap();

        let audited = crate::audit::audit_project_file(&main_path, &parse(src))
            .expect("SDL3 batched triangle program should pass Stage 3");
        let c_code = generate_c_with_file(
            "main.aware",
            &audited.merged_program,
            &audited.bridge_modules,
            TargetPlatform::LinuxX86_64,
        )
        .expect("SDL3 batched triangle codegen should succeed");

        let bin_path = dir.join("tri_batch_test");
        let opts = BuildOptions {
            extra_c_sources: vec![dir.join("os_bridge/sdl3_bridge.c")],
            extra_include_dirs: vec![dir.join("os_bridge")],
            extra_link_flags: vec!["-lSDL3".to_string(), "-Werror".to_string()],
            requires_sdl3: true,
            ..Default::default()
        };
        compile_c_to_binary_with_options(
            &c_code,
            &bin_path,
            None,
            TargetPlatform::LinuxX86_64,
            &opts,
        )
        .expect("SDL3 batched triangle build must compile cleanly against -lSDL3 with -Werror");

        let run_out = Command::new(&bin_path)
            .env("SDL_VIDEODRIVER", "dummy")
            .output()
            .expect("failed to execute headless SDL3 batched triangle binary");
        let _ = fs::remove_dir_all(&dir);
        assert!(
            run_out.status.success(),
            "headless SDL3 batched triangle binary failed: stderr={}",
            String::from_utf8_lossy(&run_out.stderr)
        );
    }

    #[test]
    fn compiles_and_executes_disjoint_field_in_inout_zero_warnings() {
        let src = r#"
            struct ScreenTri {
                id: Int,
                depth: Float,
            }

            struct Frame {
                order: [Int; 4],
                tris: [ScreenTri; 4],
            }

            fn sort_tri_indices(inout order: [Int], in tris: [ScreenTri], count: Int) -> Void r [] w [] {
                for i in 0..count {
                    for j in (i + 1)..count {
                        let a = order[i];
                        let b = order[j];
                        if (tris[b].depth > tris[a].depth) {
                            order[i] = b;
                            order[j] = a;
                        }
                    }
                }
            }

            fn main() -> Int r [] w [OsConsole] {
                let mut f = Frame {
                    order: [0, 1, 2, 3],
                    tris: [
                        ScreenTri { id: 10, depth: 2.5 },
                        ScreenTri { id: 20, depth: 9.0 },
                        ScreenTri { id: 30, depth: 1.0 },
                        ScreenTri { id: 40, depth: 5.5 },
                    ],
                };
                sort_tri_indices(f.order, f.tris, 4);
                os_log("first_id", f.tris[f.order[0]].id);
                os_log("second_id", f.tris[f.order[1]].id);
                os_log("third_id", f.tris[f.order[2]].id);
                os_log("fourth_id", f.tris[f.order[3]].id);
                return 0;
            }
        "#;

        let program = parse(src);
        let (lock, bridge) = bridge_fixture();
        audit_in_memory("disjoint.aware", &program, Some(&lock), &bridge)
            .expect("disjoint field in/inout program should pass Stage 3");
        let c_code = generate_c_with_file(
            "disjoint.aware",
            &program,
            &bridge,
            TargetPlatform::LinuxX86_64,
        )
        .expect("Stage 4 codegen should succeed");

        let bin_path = std::env::temp_dir().join(format!(
            "awarec_disjoint_{}",
            std::process::id()
        ));
        let opts = BuildOptions {
            extra_link_flags: vec!["-Werror".to_string()],
            ..Default::default()
        };
        compile_c_to_binary_with_options(
            &c_code,
            &bin_path,
            None,
            TargetPlatform::LinuxX86_64,
            &opts,
        )
        .expect("disjoint field in/inout C11 must compile with zero warnings (-Werror)");

        let run_out = Command::new(&bin_path).output().unwrap();
        let _ = fs::remove_file(&bin_path);
        assert!(
            run_out.status.success(),
            "binary failed: stderr={}",
            String::from_utf8_lossy(&run_out.stderr)
        );
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        assert!(stdout.contains("[aware] first_id: 20"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] second_id: 40"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] third_id: 10"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] fourth_id: 30"), "got:\n{stdout}");
    }

    #[test]
    fn compiles_and_executes_file_read_bytes_roundtrip_and_missing_file_error() {
        let dir = std::env::temp_dir().join(format!(
            "awarec_file_read_bytes_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let bin_file = dir.join("sample.wav");
        let missing_file = dir.join("does_not_exist.bin");

        let src = format!(
            r#"
            fn main() -> Int r [OsFs] w [OsFs, OsConsole] {{
                // Mini binary header + embedded 0x00 and 0xFF bytes
                let payload = [82, 73, 70, 70, 0, 0, 255, 128, 0, 42, 255];
                file_write_bytes("{bin_file}", payload);
                let raw = file_read_bytes("{bin_file}");
                os_log("len", raw.len());
                os_log("b0", raw.get(0));
                os_log("b4", raw.get(4));
                os_log("b5", raw.get(5));
                os_log("b6", raw.get(6));
                os_log("b7", raw.get(7));
                os_log("b8", raw.get(8));
                os_log("b9", raw.get(9));
                os_log("b10", raw.get(10));
                return 0;
            }}
        "#,
            bin_file = bin_file.display()
        );

        let program = parse(&src);
        let (lock, bridge) = bridge_fixture();
        audit_in_memory("read_bytes.aware", &program, Some(&lock), &bridge)
            .expect("file_read_bytes round-trip program should pass Stage 3");
        let c_code = generate_c_with_file(
            "read_bytes.aware",
            &program,
            &bridge,
            TargetPlatform::LinuxX86_64,
        )
        .expect("Stage 4 codegen should succeed");

        let exe_path = dir.join("read_bytes_ok");
        let opts = BuildOptions {
            extra_link_flags: vec!["-Werror".to_string()],
            ..Default::default()
        };
        compile_c_to_binary_with_options(
            &c_code,
            &exe_path,
            None,
            TargetPlatform::LinuxX86_64,
            &opts,
        )
        .expect("file_read_bytes C11 must compile with zero warnings (-Werror)");

        let run_out = Command::new(&exe_path).output().unwrap();
        assert!(
            run_out.status.success(),
            "binary failed: stderr={}",
            String::from_utf8_lossy(&run_out.stderr)
        );
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        assert!(stdout.contains("[aware] len: 11"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] b0: 82"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] b4: 0"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] b5: 0"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] b6: 255"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] b7: 128"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] b8: 0"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] b9: 42"), "got:\n{stdout}");
        assert!(stdout.contains("[aware] b10: 255"), "got:\n{stdout}");

        // Verify loud failure with accurate file:line on missing file
        let miss_src = format!(
            r#"
            fn main() -> Int r [OsFs] w [] {{
                let raw = file_read_bytes("{missing}");
                return raw.len();
            }}
        "#,
            missing = missing_file.display()
        );
        let miss_prog = parse(&miss_src);
        audit_in_memory("missing_bytes.aware", &miss_prog, None, &[])
            .expect("missing-file test program should pass Stage 3");
        let miss_c = generate_c_with_file(
            "missing_bytes.aware",
            &miss_prog,
            &[],
            TargetPlatform::LinuxX86_64,
        )
        .expect("missing-file codegen should succeed");
        let miss_exe = dir.join("read_bytes_missing");
        compile_c_to_binary_with_options(
            &miss_c,
            &miss_exe,
            None,
            TargetPlatform::LinuxX86_64,
            &opts,
        )
        .expect("missing-file C11 must compile cleanly");

        let miss_out = Command::new(&miss_exe).output().unwrap();
        let _ = fs::remove_dir_all(&dir);
        assert!(
            !miss_out.status.success(),
            "file_read_bytes on missing file must exit non-zero"
        );
        let stderr = String::from_utf8_lossy(&miss_out.stderr);
        assert!(
            stderr.contains("aware file_read_bytes error")
                && stderr.contains("missing_bytes.aware:")
                && stderr.contains("does_not_exist.bin"),
            "expected loud file_read_bytes error with file:line and path, got:\n{stderr}"
        );
    }

    #[test]
    fn sdl3_batched_lines_compile_cleanly_and_run_headless() {
        let project_root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let cc = match find_c_compiler(TargetPlatform::LinuxX86_64) {
            Ok(c) => c,
            Err(_) => return,
        };
        if check_sdl3_available(
            &cc,
            TargetPlatform::LinuxX86_64,
            &[project_root.join("os_bridge")],
            &["-lSDL3".to_string()],
        )
        .is_err()
        {
            return;
        }

        let dir = std::env::temp_dir().join(format!(
            "awarec_sdl3_line_batch_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("os_bridge")).unwrap();
        fs::write(
            dir.join("os_bridge/io.aware"),
            include_str!("../os_bridge/io.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/fs.aware"),
            include_str!("../os_bridge/fs.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/proc.aware"),
            include_str!("../os_bridge/proc.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/sdl3.aware"),
            include_str!("../os_bridge/sdl3.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/sdl3_bridge.h"),
            include_str!("../os_bridge/sdl3_bridge.h"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/sdl3_bridge.c"),
            include_str!("../os_bridge/sdl3_bridge.c"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/gfx3d.aware"),
            include_str!("../os_bridge/gfx3d.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/audio.aware"),
            include_str!("../os_bridge/audio.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/net.aware"),
            include_str!("../os_bridge/net.aware"),
        )
        .unwrap();
        fs::write(dir.join("bridge.lock"), include_str!("../bridge.lock")).unwrap();

        let main_path = dir.join("main.aware");
        let src = r#"
            import "os_bridge/sdl3.aware";

            fn main() -> Int r [Input] w [Display] {
                let ok = display_open("Line Batch Test", 320, 200);
                if (ok == 0) {
                    return 1;
                }
                for frame in 0..5 {
                    let quit = input_poll();
                    if (quit == 1) {
                        break;
                    }
                    display_clear(8, 10, 14);
                    display_begin_lines();
                    // Connected polyline strip (coalesced into one SDL_RenderLines call)
                    display_push_line(10, 10, 100, 10, 255, 220, 80, 255);
                    display_push_line(100, 10, 100, 80, 255, 220, 80, 255);
                    display_push_line(100, 80, 10, 10, 255, 220, 80, 255);
                    // Disconnected same-color segments + alpha-blended color transition
                    for i in 0..24 {
                        let y = 90 + (i * 4) + frame;
                        display_push_line(10, y, 300, y, 80, 200, 255, 160);
                    }
                    display_flush_lines();
                    // Verify legacy single-line API remains backwards compatible.
                    display_draw_line(0, 0, 319, 199, 255, 255, 255);
                    display_present();
                }
                display_close();
                return 0;
            }
        "#;
        fs::write(&main_path, src).unwrap();

        let audited = crate::audit::audit_project_file(&main_path, &parse(src))
            .expect("SDL3 batched line program should pass Stage 3");
        let c_code = generate_c_with_file(
            "main.aware",
            &audited.merged_program,
            &audited.bridge_modules,
            TargetPlatform::LinuxX86_64,
        )
        .expect("SDL3 batched line codegen should succeed");

        let bin_path = dir.join("line_batch_test");
        let opts = BuildOptions {
            extra_c_sources: vec![dir.join("os_bridge/sdl3_bridge.c")],
            extra_include_dirs: vec![dir.join("os_bridge")],
            extra_link_flags: vec!["-lSDL3".to_string(), "-Werror".to_string()],
            requires_sdl3: true,
            ..Default::default()
        };
        compile_c_to_binary_with_options(
            &c_code,
            &bin_path,
            None,
            TargetPlatform::LinuxX86_64,
            &opts,
        )
        .expect("SDL3 batched line build must compile cleanly against -lSDL3 with -Werror");

        let run_out = Command::new(&bin_path)
            .env("SDL_VIDEODRIVER", "dummy")
            .output()
            .expect("failed to execute headless SDL3 batched line binary");
        let _ = fs::remove_dir_all(&dir);
        assert!(
            run_out.status.success(),
            "headless SDL3 batched line binary failed: stderr={}",
            String::from_utf8_lossy(&run_out.stderr)
        );
    }

    #[test]
    fn compiles_and_executes_parallel_for_heavy_and_small_cutoff_pedantic_zero_warnings() {
        let src = r#"
            const HEAVY_N: Int = 100000;
            const SMALL_N: Int = 64;

            fn compute_elem(x: Float, idx: Int, bias: Float) -> Float r [] w [] {
                let a = sin(x) * cos(x + bias);
                let b = sqrt(abs(x) + 1.0);
                return a + b + ((idx % 17) as Float) * 0.25;
            }

            fn fill_input(inout arr: [Float], n: Int) -> Void r [] w [] {
                parallel_for i in 0..n {
                    arr[i] = (i as Float) * 0.001 + 0.5;
                }
            }

            fn run_parallel(in src: [Float], inout dst: [Float], bias: Float, n: Int) -> Void r [] w [] {
                parallel_for i in 0..n {
                    dst[i] = compute_elem(src[i], i, bias);
                }
            }

            fn run_serial(in src: [Float], inout dst: [Float], bias: Float, n: Int) -> Void r [] w [] {
                for i in 0..n {
                    dst[i] = compute_elem(src[i], i, bias);
                }
            }

            fn main() -> Int r [] w [OsConsole] {
                // 1. Small loop (< 256 cutoff) runs cleanly on main-thread fast path.
                let mut small_in = [0.0; SMALL_N];
                let mut small_par = [0.0; SMALL_N];
                let mut small_ref = [0.0; SMALL_N];
                fill_input(small_in, SMALL_N);
                run_parallel(small_in, small_par, 0.3, SMALL_N);
                run_serial(small_in, small_ref, 0.3, SMALL_N);
                let mut small_mismatches = 0;
                for i in 0..SMALL_N {
                    if (abs(small_par[i] - small_ref[i]) > 0.000000000001) {
                        small_mismatches += 1;
                    }
                }

                // 2. Heavy loop (100,000 elements) across persistent pthread worker pool,
                //    invoked multiple times to verify pool reuse and exact match vs serial.
                let mut heavy_in = [0.0; HEAVY_N];
                let mut heavy_par = [0.0; HEAVY_N];
                let mut heavy_ref = [0.0; HEAVY_N];
                fill_input(heavy_in, HEAVY_N);
                run_parallel(heavy_in, heavy_par, 0.75, HEAVY_N);
                run_parallel(heavy_in, heavy_par, 1.25, HEAVY_N);
                run_serial(heavy_in, heavy_ref, 1.25, HEAVY_N);

                let mut heavy_mismatches = 0;
                for i in 0..HEAVY_N {
                    if (abs(heavy_par[i] - heavy_ref[i]) > 0.000000000001) {
                        heavy_mismatches += 1;
                    }
                }

                os_log("small_mismatches", small_mismatches);
                os_log("heavy_mismatches", heavy_mismatches);
                os_log("sample_0", (heavy_par[0] * 1000.0) as Int);
                os_log("sample_last", (heavy_par[HEAVY_N - 1] * 1000.0) as Int);
                return small_mismatches + heavy_mismatches;
            }
        "#;

        let program = parse(src);
        let (lock, bridge) = bridge_fixture();
        audit_in_memory("parallel_compute.aware", &program, Some(&lock), &bridge)
            .expect("parallel_for compute program should pass Stage 3");
        let c_code = generate_c_with_file(
            "parallel_compute.aware",
            &program,
            &bridge,
            TargetPlatform::LinuxX86_64,
        )
        .expect("Stage 4 codegen should succeed");

        assert!(
            c_code.contains("AWARE_USES_PTHREAD"),
            "expected persistent pthread worker pool runtime in generated C"
        );
        assert!(
            c_code.contains("AWARE_PARALLEL_CUTOFF 256LL"),
            "expected < 256 small-loop cutoff in generated C"
        );
        assert!(
            c_code.contains("atexit(aware_pool_shutdown)"),
            "expected atexit pool shutdown registration"
        );

        let bin_path = std::env::temp_dir().join(format!(
            "awarec_parallel_for_{}",
            std::process::id()
        ));
        // Compile with strict `-Werror -pedantic` AND zero manual `-pthread` flag
        // to confirm `-pthread` is auto-linked cleanly.
        let opts = BuildOptions {
            extra_link_flags: vec!["-Werror".to_string(), "-pedantic".to_string()],
            ..Default::default()
        };
        compile_c_to_binary_with_options(
            &c_code,
            &bin_path,
            None,
            TargetPlatform::LinuxX86_64,
            &opts,
        )
        .expect("parallel_for C11 must compile with zero -Wall -Wextra -Werror -pedantic warnings and auto-linked -pthread");

        let run_out = Command::new(&bin_path).output().unwrap();
        let _ = fs::remove_file(&bin_path);
        assert!(
            run_out.status.success(),
            "parallel_for binary failed: status={:?}, stderr={}",
            run_out.status,
            String::from_utf8_lossy(&run_out.stderr)
        );
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        assert!(
            stdout.contains("[aware] small_mismatches: 0"),
            "expected 0 small-loop mismatches, got:\n{stdout}"
        );
        assert!(
            stdout.contains("[aware] heavy_mismatches: 0"),
            "expected 0 heavy-loop mismatches across 100,000 elements, got:\n{stdout}"
        );
    }

    /// Builds a minimal, spec-compliant binary glTF 2.0 (`.glb`) fixture in memory:
    /// a 2-triangle textured quad (`POSITION`, `NORMAL`, `TEXCOORD_0`, intentionally
    /// omitting `COLOR_0` to exercise default white vertex colors + single warning)
    /// with an embedded 2x2 RGBA PNG `baseColorTexture`.
    fn build_test_glb_fixture() -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            let mut crc = 0xFFFF_FFFFu32;
            for &b in data {
                crc ^= b as u32;
                for _ in 0..8 {
                    crc = if (crc & 1) != 0 {
                        (crc >> 1) ^ 0xEDB8_8320
                    } else {
                        crc >> 1
                    };
                }
            }
            !crc
        }

        fn push_png_chunk(out: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]) {
            out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            let crc_start = out.len();
            out.extend_from_slice(tag);
            out.extend_from_slice(payload);
            let crc = crc32(&out[crc_start..]);
            out.extend_from_slice(&crc.to_be_bytes());
        }

        // 1. Minimal valid 2x2 RGBA PNG (uncompressed zlib stored block)
        let mut png: Vec<u8> = vec![137, 80, 78, 71, 13, 10, 26, 10];
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&2u32.to_be_bytes()); // width
        ihdr.extend_from_slice(&2u32.to_be_bytes()); // height
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
        push_png_chunk(&mut png, b"IHDR", &ihdr);

        let raw_scanlines: [u8; 18] = [
            0, 240, 220, 60, 255, 30, 60, 200, 255, // row 0 (top)
            0, 30, 60, 200, 255, 240, 220, 60, 255, // row 1 (bottom)
        ];
        let mut s1 = 1u32;
        let mut s2 = 0u32;
        for &b in &raw_scanlines {
            s1 = (s1 + b as u32) % 65521;
            s2 = (s2 + s1) % 65521;
        }
        let adler = (s2 << 16) | s1;
        let len16 = raw_scanlines.len() as u16;
        let mut zlib = Vec::with_capacity(2 + 5 + raw_scanlines.len() + 4);
        zlib.extend_from_slice(&[0x78, 0x01]); // zlib header (no compression)
        zlib.push(0x01); // BFINAL=1, BTYPE=00 (stored)
        zlib.extend_from_slice(&len16.to_le_bytes());
        zlib.extend_from_slice(&(!len16).to_le_bytes());
        zlib.extend_from_slice(&raw_scanlines);
        zlib.extend_from_slice(&adler.to_be_bytes());
        push_png_chunk(&mut png, b"IDAT", &zlib);
        push_png_chunk(&mut png, b"IEND", &[]);

        // 2. Binary buffer chunk: positions (48B) + normals (48B) + uvs (32B) + indices (12B) + png
        let mut bin = Vec::new();
        let positions: [f32; 12] = [
            -0.5, -0.5, 0.0,
             0.5, -0.5, 0.0,
             0.5,  0.5, 0.0,
            -0.5,  0.5, 0.0,
        ];
        for f in positions {
            bin.extend_from_slice(&f.to_le_bytes());
        }
        let normals: [f32; 12] = [
            0.0, 0.0, 1.0,
            0.0, 0.0, 1.0,
            0.0, 0.0, 1.0,
            0.0, 0.0, 1.0,
        ];
        for f in normals {
            bin.extend_from_slice(&f.to_le_bytes());
        }
        let uvs: [f32; 8] = [0.0, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0];
        for f in uvs {
            bin.extend_from_slice(&f.to_le_bytes());
        }
        let indices: [u16; 6] = [0, 1, 2, 0, 2, 3];
        for idx in indices {
            bin.extend_from_slice(&idx.to_le_bytes());
        }
        let png_offset = bin.len(); // 140 (4-byte aligned)
        let png_len = png.len();
        bin.extend_from_slice(&png);
        while bin.len() % 4 != 0 {
            bin.push(0);
        }

        // 3. glTF 2.0 JSON chunk
        let json_str = format!(
            concat!(
                "{{",
                "\"asset\":{{\"version\":\"2.0\"}},",
                "\"buffers\":[{{\"byteLength\":{buf_len}}}],",
                "\"bufferViews\":[",
                "{{\"buffer\":0,\"byteOffset\":0,\"byteLength\":48,\"target\":34962}},",
                "{{\"buffer\":0,\"byteOffset\":48,\"byteLength\":48,\"target\":34962}},",
                "{{\"buffer\":0,\"byteOffset\":96,\"byteLength\":32,\"target\":34962}},",
                "{{\"buffer\":0,\"byteOffset\":128,\"byteLength\":12,\"target\":34963}},",
                "{{\"buffer\":0,\"byteOffset\":{png_offset},\"byteLength\":{png_len}}}",
                "],",
                "\"accessors\":[",
                "{{\"bufferView\":0,\"componentType\":5126,\"count\":4,\"type\":\"VEC3\",\"min\":[-0.5,-0.5,0.0],\"max\":[0.5,0.5,0.0]}},",
                "{{\"bufferView\":1,\"componentType\":5126,\"count\":4,\"type\":\"VEC3\"}},",
                "{{\"bufferView\":2,\"componentType\":5126,\"count\":4,\"type\":\"VEC2\"}},",
                "{{\"bufferView\":3,\"componentType\":5123,\"count\":6,\"type\":\"SCALAR\"}}",
                "],",
                "\"images\":[{{\"bufferView\":4,\"mimeType\":\"image/png\"}}],",
                "\"textures\":[{{\"source\":0}}],",
                "\"materials\":[{{\"pbrMetallicRoughness\":{{\"baseColorTexture\":{{\"index\":0}}}}}}],",
                "\"meshes\":[{{\"primitives\":[{{\"attributes\":{{\"POSITION\":0,\"NORMAL\":1,\"TEXCOORD_0\":2}},\"indices\":3,\"material\":0}}]}}]",
                "}}"
            ),
            buf_len = bin.len(),
            png_offset = png_offset,
            png_len = png_len
        );
        let mut json = json_str.into_bytes();
        while json.len() % 4 != 0 {
            json.push(b' ');
        }

        let total_len = (12 + 8 + json.len() + 8 + bin.len()) as u32;
        let mut glb = Vec::with_capacity(total_len as usize);
        glb.extend_from_slice(&0x4654_6C67u32.to_le_bytes()); // "glTF"
        glb.extend_from_slice(&2u32.to_le_bytes()); // version 2
        glb.extend_from_slice(&total_len.to_le_bytes());
        glb.extend_from_slice(&(json.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x4E4F_534Au32.to_le_bytes()); // "JSON"
        glb.extend_from_slice(&json);
        glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x004E_4942u32.to_le_bytes()); // "BIN\0"
        glb.extend_from_slice(&bin);
        glb
    }

    /// Builds a 3-primitive binary glTF 2.0 (`.glb`) assembly fixture with distinct
    /// scene node transforms (translation + scale):
    ///   - primitive 0 (node 0 at [-1.0, 0.0, 0.0], scale [0.8, 0.8, 0.8]): textured quad (image 0)
    ///   - primitive 1 (node 1 at [ 0.0, 0.25, 0.0], scale [0.6, 0.6, 0.6]): textured quad sharing image 0 (deduplicated!)
    ///   - primitive 2 (node 2 at [+1.0, 0.0, 0.0], scale [0.5, 0.5, 0.5]): untextured quad with baseColorFactor (0.2, 0.8, 0.3, 1.0)
    fn build_test_multi_prim_glb_fixture() -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            let mut crc = 0xFFFF_FFFFu32;
            for &b in data {
                crc ^= b as u32;
                for _ in 0..8 {
                    crc = if (crc & 1) != 0 {
                        (crc >> 1) ^ 0xEDB8_8320
                    } else {
                        crc >> 1
                    };
                }
            }
            !crc
        }

        fn push_png_chunk(out: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]) {
            out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            let crc_start = out.len();
            out.extend_from_slice(tag);
            out.extend_from_slice(payload);
            let crc = crc32(&out[crc_start..]);
            out.extend_from_slice(&crc.to_be_bytes());
        }

        let mut png: Vec<u8> = vec![137, 80, 78, 71, 13, 10, 26, 10];
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&2u32.to_be_bytes());
        ihdr.extend_from_slice(&2u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        push_png_chunk(&mut png, b"IHDR", &ihdr);

        let raw_scanlines: [u8; 18] = [
            0, 240, 220, 60, 255, 30, 60, 200, 255,
            0, 30, 60, 200, 255, 240, 220, 60, 255,
        ];
        let mut s1 = 1u32;
        let mut s2 = 0u32;
        for &b in &raw_scanlines {
            s1 = (s1 + b as u32) % 65521;
            s2 = (s2 + s1) % 65521;
        }
        let adler = (s2 << 16) | s1;
        let len16 = raw_scanlines.len() as u16;
        let mut zlib = Vec::with_capacity(2 + 5 + raw_scanlines.len() + 4);
        zlib.extend_from_slice(&[0x78, 0x01, 0x01]);
        zlib.extend_from_slice(&len16.to_le_bytes());
        zlib.extend_from_slice(&(!len16).to_le_bytes());
        zlib.extend_from_slice(&raw_scanlines);
        zlib.extend_from_slice(&adler.to_be_bytes());
        push_png_chunk(&mut png, b"IDAT", &zlib);
        push_png_chunk(&mut png, b"IEND", &[]);

        let mut bin = Vec::new();
        let positions: [f32; 12] = [
            -0.5, -0.5, 0.0,
             0.5, -0.5, 0.0,
             0.5,  0.5, 0.0,
            -0.5,  0.5, 0.0,
        ];
        for f in positions {
            bin.extend_from_slice(&f.to_le_bytes());
        }
        let normals: [f32; 12] = [
            0.0, 0.0, 1.0,
            0.0, 0.0, 1.0,
            0.0, 0.0, 1.0,
            0.0, 0.0, 1.0,
        ];
        for f in normals {
            bin.extend_from_slice(&f.to_le_bytes());
        }
        let uvs: [f32; 8] = [0.0, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0];
        for f in uvs {
            bin.extend_from_slice(&f.to_le_bytes());
        }
        let indices: [u16; 6] = [0, 1, 2, 0, 2, 3];
        for idx in indices {
            bin.extend_from_slice(&idx.to_le_bytes());
        }
        let png_offset = bin.len();
        let png_len = png.len();
        bin.extend_from_slice(&png);
        while bin.len() % 4 != 0 {
            bin.push(0);
        }

        let json_str = format!(
            concat!(
                "{{",
                "\"asset\":{{\"version\":\"2.0\"}},",
                "\"scene\":0,",
                "\"scenes\":[{{\"nodes\":[0,1,2]}}],",
                "\"nodes\":[",
                "{{\"mesh\":0,\"translation\":[-1.0,0.0,0.0],\"scale\":[0.8,0.8,0.8]}},",
                "{{\"mesh\":1,\"translation\":[0.0,0.25,0.0],\"scale\":[0.6,0.6,0.6]}},",
                "{{\"mesh\":2,\"translation\":[1.0,0.0,0.0],\"scale\":[0.5,0.5,0.5]}}",
                "],",
                "\"buffers\":[{{\"byteLength\":{buf_len}}}],",
                "\"bufferViews\":[",
                "{{\"buffer\":0,\"byteOffset\":0,\"byteLength\":48,\"target\":34962}},",
                "{{\"buffer\":0,\"byteOffset\":48,\"byteLength\":48,\"target\":34962}},",
                "{{\"buffer\":0,\"byteOffset\":96,\"byteLength\":32,\"target\":34962}},",
                "{{\"buffer\":0,\"byteOffset\":128,\"byteLength\":12,\"target\":34963}},",
                "{{\"buffer\":0,\"byteOffset\":{png_offset},\"byteLength\":{png_len}}}",
                "],",
                "\"accessors\":[",
                "{{\"bufferView\":0,\"componentType\":5126,\"count\":4,\"type\":\"VEC3\",\"min\":[-0.5,-0.5,0.0],\"max\":[0.5,0.5,0.0]}},",
                "{{\"bufferView\":1,\"componentType\":5126,\"count\":4,\"type\":\"VEC3\"}},",
                "{{\"bufferView\":2,\"componentType\":5126,\"count\":4,\"type\":\"VEC2\"}},",
                "{{\"bufferView\":3,\"componentType\":5123,\"count\":6,\"type\":\"SCALAR\"}}",
                "],",
                "\"images\":[{{\"bufferView\":4,\"mimeType\":\"image/png\"}}],",
                "\"textures\":[{{\"source\":0}}],",
                "\"materials\":[",
                "{{\"pbrMetallicRoughness\":{{\"baseColorTexture\":{{\"index\":0}}}}}},",
                "{{\"pbrMetallicRoughness\":{{\"baseColorFactor\":[0.2,0.8,0.3,1.0]}}}}",
                "],",
                "\"meshes\":[",
                "{{\"primitives\":[{{\"attributes\":{{\"POSITION\":0,\"NORMAL\":1,\"TEXCOORD_0\":2}},\"indices\":3,\"material\":0}}]}},",
                "{{\"primitives\":[{{\"attributes\":{{\"POSITION\":0,\"NORMAL\":1,\"TEXCOORD_0\":2}},\"indices\":3,\"material\":0}}]}},",
                "{{\"primitives\":[{{\"attributes\":{{\"POSITION\":0,\"NORMAL\":1,\"TEXCOORD_0\":2}},\"indices\":3,\"material\":1}}]}}",
                "]",
                "}}"
            ),
            buf_len = bin.len(),
            png_offset = png_offset,
            png_len = png_len
        );
        let mut json = json_str.into_bytes();
        while json.len() % 4 != 0 {
            json.push(b' ');
        }

        let total_len = (12 + 8 + json.len() + 8 + bin.len()) as u32;
        let mut glb = Vec::with_capacity(total_len as usize);
        glb.extend_from_slice(&0x4654_6C67u32.to_le_bytes());
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&total_len.to_le_bytes());
        glb.extend_from_slice(&(json.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
        glb.extend_from_slice(&json);
        glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x004E_4942u32.to_le_bytes());
        glb.extend_from_slice(&bin);
        glb
    }

    #[test]
    fn gfx3d_opengl46_bridge_compiles_pedantic_zero_warnings_and_smoke_tests() {
        let project_root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let cc = match find_c_compiler(TargetPlatform::LinuxX86_64) {
            Ok(c) => c,
            Err(_) => return,
        };
        if check_sdl3_available(
            &cc,
            TargetPlatform::LinuxX86_64,
            &[project_root.join("os_bridge")],
            &["-lSDL3".to_string()],
        )
        .is_err()
        {
            return;
        }

        let dir = std::env::temp_dir().join(format!(
            "awarec_gfx3d_gl46_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("os_bridge")).unwrap();
        fs::write(
            dir.join("os_bridge/io.aware"),
            include_str!("../os_bridge/io.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/fs.aware"),
            include_str!("../os_bridge/fs.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/proc.aware"),
            include_str!("../os_bridge/proc.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/sdl3.aware"),
            include_str!("../os_bridge/sdl3.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/gfx3d.aware"),
            include_str!("../os_bridge/gfx3d.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/gfx3d_gl_bridge.h"),
            include_str!("../os_bridge/gfx3d_gl_bridge.h"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/gfx3d_gl_bridge.c"),
            include_str!("../os_bridge/gfx3d_gl_bridge.c"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/gfx3d_hud2d.h"),
            include_str!("../os_bridge/gfx3d_hud2d.h"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/gfx3d_glb_loader.h"),
            include_str!("../os_bridge/gfx3d_glb_loader.h"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/gfx3d_glb_loader.c"),
            include_str!("../os_bridge/gfx3d_glb_loader.c"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/cgltf.h"),
            include_str!("../os_bridge/cgltf.h"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/stb_image.h"),
            include_str!("../os_bridge/stb_image.h"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/audio.aware"),
            include_str!("../os_bridge/audio.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/net.aware"),
            include_str!("../os_bridge/net.aware"),
        )
        .unwrap();
        fs::write(dir.join("bridge.lock"), include_str!("../bridge.lock")).unwrap();
        let fixture_path = dir.join("fixture.glb");
        fs::write(&fixture_path, build_test_glb_fixture()).unwrap();
        let multi_fixture_path = dir.join("multi.glb");
        fs::write(&multi_fixture_path, build_test_multi_prim_glb_fixture()).unwrap();

        let main_path = dir.join("main.aware");
        let src = format!(
            r#"
            import "os_bridge/gfx3d.aware";

            fn main() -> Int r [Display, Input, Time, OsFs] w [Display, Input, Audio, OsConsole] {{
                let backend = gfx3d_backend_name();
                os_log(backend, backend.len());
                let pre_size = gfx3d_window_width() + gfx3d_window_height();
                os_log("gl_pre_size", pre_size);
                let math_ok = (floor(3.9) == 3.0) && (abs(tan(0.0)) < 0.0001) && (atan2(1.0, 1.0) > 0.78 && atan2(1.0, 1.0) < 0.79);
                if (math_ok) {{
                    os_log("gl_math_ok", 1);
                }} else {{
                    os_log("gl_math_ok", 0);
                }}
                let ok = gfx3d_open("Aware GL 4.6 Smoke", 320, 200);
                if (ok == 0) {{
                    os_log("gl_context_unavailable", 0);
                    return 0;
                }}
                let ver = gfx3d_version_string();
                os_log(ver, ver.len());
                let win_w = gfx3d_window_width();
                let win_h = gfx3d_window_height();
                os_log("gl_win_w", win_w);
                os_log("gl_win_h", win_h);
                let rel_on = gfx3d_set_relative_mouse(true);
                let rel_off = gfx3d_set_relative_mouse(false);
                if (rel_on && rel_off) {{
                    os_log("gl_rel_toggled", 1);
                }} else {{
                    os_log("gl_rel_toggled", 0);
                }}

                let verts = [
                   -0.5, -0.5, 0.0,  0.0, 0.0, 1.0,  1.0, 1.0, 1.0,  0.0, 0.0,
                    0.5, -0.5, 0.0,  0.0, 0.0, 1.0,  1.0, 1.0, 1.0,  1.0, 0.0,
                    0.5,  0.5, 0.0,  0.0, 0.0, 1.0,  1.0, 1.0, 1.0,  1.0, 1.0,
                   -0.5,  0.5, 0.0,  0.0, 0.0, 1.0,  1.0, 1.0, 1.0,  0.0, 1.0
                ];
                let idx = [0, 1, 2, 0, 2, 3];
                let checker = [
                    255, 255, 255, 255,   30,  30,  30, 255,
                     30,  30,  30, 255,  255, 255, 255, 255
                ];
                let model = [
                    1.0, 0.0, 0.0, 0.0,
                    0.0, 1.0, 0.0, 0.0,
                    0.0, 0.0, 1.0, 0.0,
                    0.0, 0.0, 0.0, 1.0
                ];
                let mesh = gfx3d_mesh_create(verts, idx);
                let tex = gfx3d_texture_create(checker, 2, 2);
                let glb_mesh = gfx3d_load_glb_mesh("{fixture}");
                let glb_tex = gfx3d_load_glb_texture("{fixture}");
                let multi_count = gfx3d_glb_primitive_count("{multi}");
                let doc = gfx3d_glb_open("{multi}");
                let doc_count = gfx3d_glb_doc_primitive_count(doc);
                let m0 = gfx3d_glb_doc_load_mesh(doc, 0);
                let t0 = gfx3d_glb_doc_load_texture(doc, 0);
                let m1 = gfx3d_glb_doc_load_mesh(doc, 1);
                let t1 = gfx3d_glb_doc_load_texture(doc, 1);
                let m2 = gfx3d_glb_doc_load_mesh(doc, 2);
                let t2 = gfx3d_glb_doc_load_texture(doc, 2);
                let oob_hi = gfx3d_glb_doc_load_mesh(doc, 99);
                let oob_lo = gfx3d_glb_doc_load_texture(doc, -1);
                gfx3d_glb_close(doc);
                let bad_doc = gfx3d_glb_doc_primitive_count(99);
                gfx3d_glb_close(99);
                let missing_glb = gfx3d_load_glb_mesh("/nonexistent/aware_missing_fixture.glb");
                os_log("glb_loaded", glb_mesh + glb_tex);
                os_log("multi_count", multi_count);
                os_log("doc_count", doc_count);
                os_log("doc_tex_dedup", t0 - t1);
                os_log("multi_t2_fallback", t2);
                os_log("multi_oob", oob_hi + oob_lo + bad_doc);
                os_log("glb_missing", missing_glb);
                gfx3d_set_camera(0.0, 0.0, 3.0, 0.0, 0.0, 0.0, 60.0, 0.1, 100.0);
                gfx3d_set_light(-0.5, -1.0, -0.5, 1.0, 0.98, 0.95);
                gfx3d_set_ambient(0.05, 0.05, 0.12);
                gfx3d_set_ambient(-0.2, 0.05, 0.12);
                gfx3d_point_light_set(0, -2.5, 1.0, 2.0, 1.0, 0.2, 0.2, 2.5, 8.0);
                gfx3d_point_light_set(1,  2.5, 1.0, 2.0, 0.2, 0.4, 1.0, 2.5, 8.0);
                gfx3d_point_light_set(2,  0.0, 3.0, 1.0, 1.0, 0.9, 0.5, -1.0, -2.0);
                gfx3d_point_light_set(-1, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 5.0);
                gfx3d_point_light_set(8,  0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 5.0);
                gfx3d_point_light_disable(-1);
                gfx3d_point_light_disable(8);

                let dt = gfx3d_time_delta();
                let t0_us = gfx3d_time_ticks_us();
                let esc_down = gfx3d_key_down(KEY_ESCAPE) + gfx3d_key_down(KEY_W) + gfx3d_key_down(KEY_LSHIFT)
                    + gfx3d_key_down(KEY_1) + gfx3d_key_down(KEY_5) + gfx3d_key_down(KEY_9) + gfx3d_key_down(KEY_0);
                let quit = gfx3d_poll_event();
                let mdx = gfx3d_mouse_dx();
                let mdy = gfx3d_mouse_dy();
                if (quit == 0 && mdx == 0.0 && mdy == 0.0 && esc_down >= 0 && mesh >= 0 && tex >= 1 && glb_mesh >= 0 && glb_tex >= 1 && m0 >= 0 && t0 >= 1 && m1 >= 0 && t1 == t0 && m2 >= 0 && t2 == 0) {{
                    gfx3d_begin_frame(0.05, 0.08, 0.12);
                    gfx3d_bind_texture(tex);
                    gfx3d_draw_mesh(mesh, model);
                    gfx3d_bind_texture(glb_tex);
                    gfx3d_draw_mesh(glb_mesh, model);
                    gfx3d_bind_texture(t0);
                    gfx3d_draw_mesh(m0, model);
                    gfx3d_bind_texture(t1);
                    gfx3d_draw_mesh(m1, model);
                    gfx3d_bind_texture(t2);
                    gfx3d_draw_mesh(m2, model);
                    gfx3d_point_light_disable(1);
                    gfx3d_bind_texture(0);
                    gfx3d_draw_mesh_trs(mesh, 0.0, 0.0, -1.0, 0.0, dt, 0.0, 1.0, 1.0, 1.0);
                    gfx3d_point_lights_clear();
                    gfx3d_draw_mesh(mesh, model);
                    gfx3d_bind_texture(-1);
                    gfx3d_bind_texture(999);
                    gfx3d_end_frame();
                    let elapsed_us = gfx3d_time_ticks_us() - t0_us;
                    os_log("gl_frame_us", elapsed_us);
                    for churn_i in 0..8 {{
                        if (churn_i == 4) {{
                            gfx3d_shadows_set_enabled(1);
                            gfx3d_shadows_set_center(1.5, 0.0, -2.0);
                            gfx3d_shadows_set_bounds(-5.0, 0.0, -1.0);
                            gfx3d_shadows_set_bounds(12.0, 0.5, 40.0);
                            gfx3d_shadows_set_bias(0.002);
                            gfx3d_audio_beep(440.0, 10);
                        }}
                        let cm = gfx3d_mesh_create(verts, idx);
                        let ct = gfx3d_texture_create(checker, 2, 2);
                        gfx3d_begin_frame(0.04, 0.06, 0.10);
                        gfx3d_bind_texture(ct);
                        gfx3d_draw_mesh_trs_tinted(cm, 0.0, 0.0, 0.0, 0.0, (churn_i as Float) * 0.1, 0.0, 1.0, 1.0, 1.0, 1.0, 0.4, 0.4, 0.85);
                        let ct_mid = gfx3d_texture_create(checker, 2, 2);
                        gfx3d_bind_texture(ct_mid);
                        gfx3d_shadows_set_cast(0);
                        gfx3d_set_unlit(true);
                        gfx3d_clear_depth();
                        gfx3d_draw_mesh_trs_tinted(cm, 0.0, 0.0, -0.5, 0.0, (churn_i as Float) * 0.2, 0.0, 0.8, 0.8, 0.8, 1.0, 1.0, 0.6, 1.0);
                        gfx3d_set_unlit(false);
                        gfx3d_shadows_set_cast(1);
                        gfx3d_mesh_destroy(cm);
                        gfx3d_texture_destroy(ct);
                        gfx3d_texture_destroy(ct_mid);
                        gfx3d_draw_rect(12.0, 12.0, 120.0, 18.0, 0.1, 0.8, 0.3, 0.85);
                        gfx3d_draw_line(152.0, 120.0, 168.0, 120.0, 1.0, 1.0, 1.0, 0.9);
                        gfx3d_draw_line(160.0, 112.0, 160.0, 128.0, 1.0, 1.0, 1.0, 0.9);
                        gfx3d_draw_text("HP: 100\nAMMO: 24", 16.0, 36.0, 2.0, 1.0, 0.95, 0.8, 1.0);
                        gfx3d_end_frame();
                    }}
                    gfx3d_shadows_set_enabled(0);
                    os_println("gl_plain_println_ok");
                    os_log("gl_frame_rendered", 1);
                }}
                gfx3d_texture_destroy(t2);
                gfx3d_texture_destroy(t1);
                gfx3d_texture_destroy(t0);
                gfx3d_texture_destroy(0);
                gfx3d_texture_destroy(-1);
                gfx3d_texture_destroy(999);
                gfx3d_texture_destroy(glb_tex);
                gfx3d_texture_destroy(tex);
                gfx3d_mesh_destroy(m2);
                gfx3d_mesh_destroy(m1);
                gfx3d_mesh_destroy(m0);
                gfx3d_mesh_destroy(glb_mesh);
                gfx3d_mesh_destroy(mesh);
                gfx3d_close();
                return 0;
            }}
        "#,
            fixture = fixture_path.display(),
            multi = multi_fixture_path.display()
        );
        let src = src.as_str();
        fs::write(&main_path, src).unwrap();

        let audited = crate::audit::audit_project_file(&main_path, &parse(src))
            .expect("gfx3d OpenGL 4.6 program should pass Stage 3");
        assert!(
            program_uses_gfx3d(
                &audited.merged_program,
                &audited.imported_files,
                &audited.bridge_modules,
                &[],
            ),
            "program_uses_gfx3d must detect os_bridge/gfx3d.aware automatically"
        );

        let c_code = generate_c_with_file(
            "main.aware",
            &audited.merged_program,
            &audited.bridge_modules,
            TargetPlatform::LinuxX86_64,
        )
        .expect("gfx3d C11 codegen should succeed");

        let bin_path = dir.join("gfx3d_smoke");
        // Zero manual `-lGL` or `-lSDL3` flags in extra_link_flags: auto-linked via `requires_gfx3d`.
        let opts = BuildOptions {
            extra_c_sources: vec![
                dir.join("os_bridge/gfx3d_gl_bridge.c"),
                dir.join("os_bridge/gfx3d_glb_loader.c"),
            ],
            extra_include_dirs: vec![dir.join("os_bridge")],
            extra_link_flags: vec!["-Werror".to_string(), "-pedantic".to_string()],
            requires_gfx3d: true,
            ..Default::default()
        };
        compile_c_to_binary_with_options(
            &c_code,
            &bin_path,
            None,
            TargetPlatform::LinuxX86_64,
            &opts,
        )
        .expect("gfx3d OpenGL 4.6 bridge must compile and link cleanly with -Werror -pedantic");

        let run_out = Command::new(&bin_path)
            .env("SDL_VIDEODRIVER", "offscreen")
            .env("LIBGL_ALWAYS_SOFTWARE", "1")
            .output()
            .expect("failed to run gfx3d smoke binary");
        let _ = fs::remove_dir_all(&dir);
        assert!(
            run_out.status.success(),
            "gfx3d smoke binary failed: stderr={}",
            String::from_utf8_lossy(&run_out.stderr)
        );
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        let stderr = String::from_utf8_lossy(&run_out.stderr);
        assert!(
            stdout.contains("[aware] OpenGL 4.6 Core: 15"),
            "expected backend name 'OpenGL 4.6 Core', got:\n{stdout}"
        );
        if stdout.contains("[aware] gl_frame_rendered: 1") {
            assert!(
                stdout.contains("[aware] gl_pre_size: 0")
                    && stdout.contains("[aware] gl_math_ok: 1")
                    && stdout.contains("[aware] gl_win_w: 320")
                    && stdout.contains("[aware] gl_win_h: 200"),
                "expected GL window dimensions 0 before open and 320x200 when open, got:\n{stdout}"
            );
            assert!(
                !stderr.contains("SDL_SetWindowRelativeMouseMode failed"),
                "offscreen GL relative mouse failure should be silenced on stderr, got:\n{stderr}"
            );
            assert!(
                stdout.lines().any(|line| line == "gl_plain_println_ok"),
                "expected exact os_println line without [aware] prefix, got:\n{stdout}"
            );
            assert!(
                stdout.contains("[aware] multi_count: 3")
                    && stdout.contains("[aware] doc_count: 3")
                    && stdout.contains("[aware] doc_tex_dedup: 0")
                    && stdout.contains("[aware] multi_t2_fallback: 0")
                    && stdout.contains("[aware] multi_oob: -3"),
                "expected 3-primitive GLB count=3, deduped tex diff=0, fallback=0, and OOB=-3, got:\n{stdout}"
            );
            assert!(
                stderr.contains("prim_index 99 out of range")
                    && stderr.contains("prim_index -1 out of range")
                    && stderr.contains("invalid or closed doc handle 99"),
                "expected out-of-range prim_index and invalid doc handle 99 diagnostics on stderr, got:\n{stderr}"
            );
            assert!(
                stdout.contains("[aware] glb_missing: -1"),
                "expected missing GLB to return -1, got:\n{stdout}"
            );
            assert!(
                stderr.contains("aware_missing_fixture.glb") && stderr.contains("file_not_found"),
                "expected missing GLB diagnostic on stderr, got:\n{stderr}"
            );
            assert!(
                stderr.contains("invalid texture handle 999"),
                "expected invalid texture handle 999 diagnostic on stderr, got:\n{stderr}"
            );
            assert!(
                !stderr.contains("gfx3d_texture_destroy invalid texture handle 0"),
                "gfx3d_texture_destroy(0) must be a silent no-op, got:\n{stderr}"
            );
            assert!(
                stderr.contains("gfx3d_texture_destroy invalid texture handle -1")
                    && stderr.contains("gfx3d_texture_destroy invalid texture handle 999"),
                "expected invalid texture handle -1 and 999 diagnostics on stderr, got:\n{stderr}"
            );
            assert!(
                !stderr.contains("COLOR_0"),
                "missing optional COLOR_0 must not emit a warning on stderr, got:\n{stderr}"
            );
            assert!(
                stderr.contains("gfx3d_point_light_set invalid light index -1")
                    && stderr.contains("gfx3d_point_light_set invalid light index 8")
                    && stderr.contains("gfx3d_point_light_disable invalid light index -1")
                    && stderr.contains("gfx3d_point_light_disable invalid light index 8")
                    && stderr.contains("gfx3d_shadows_set_bounds invalid bounds"),
                "expected invalid point light index and shadow bounds diagnostics on stderr, got:\n{stderr}"
            );
        }
    }

    #[test]
    fn gfx3d_backend_flag_parsing() {
        assert_eq!(Gfx3dBackend::default(), Gfx3dBackend::OpenGl);
        assert_eq!(Gfx3dBackend::parse("opengl").unwrap(), Gfx3dBackend::OpenGl);
        assert_eq!(Gfx3dBackend::parse("GL").unwrap(), Gfx3dBackend::OpenGl);
        assert_eq!(Gfx3dBackend::parse("vulkan").unwrap(), Gfx3dBackend::Vulkan);
        assert_eq!(Gfx3dBackend::parse("VK").unwrap(), Gfx3dBackend::Vulkan);
        assert!(Gfx3dBackend::parse("dx12").is_err());
        assert_eq!(Gfx3dBackend::OpenGl.bridge_c_filename(), "gfx3d_gl_bridge.c");
        assert_eq!(Gfx3dBackend::Vulkan.bridge_c_filename(), "gfx3d_vk_bridge.c");
    }

    #[test]
    fn gfx3d_vulkan14_bridge_compiles_pedantic_zero_warnings_and_smoke_tests() {
        let Ok(cc) = find_c_compiler(TargetPlatform::LinuxX86_64) else {
            return;
        };
        if check_sdl3_available(
            &cc,
            TargetPlatform::LinuxX86_64,
            &[],
            &["-lSDL3".to_string()],
        )
        .is_err()
        {
            return;
        }
        if check_vulkan_available(
            &cc,
            TargetPlatform::LinuxX86_64,
            &[],
            &["-lvulkan".to_string()],
        )
        .is_err()
        {
            return;
        }

        let dir = std::env::temp_dir().join(format!(
            "awarec_gfx3d_vk14_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("os_bridge")).unwrap();
        fs::write(
            dir.join("os_bridge/io.aware"),
            include_str!("../os_bridge/io.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/fs.aware"),
            include_str!("../os_bridge/fs.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/proc.aware"),
            include_str!("../os_bridge/proc.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/sdl3.aware"),
            include_str!("../os_bridge/sdl3.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/gfx3d.aware"),
            include_str!("../os_bridge/gfx3d.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/gfx3d_vk_bridge.h"),
            include_str!("../os_bridge/gfx3d_vk_bridge.h"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/gfx3d_vk_bridge.c"),
            include_str!("../os_bridge/gfx3d_vk_bridge.c"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/gfx3d_hud2d.h"),
            include_str!("../os_bridge/gfx3d_hud2d.h"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/gfx3d_glb_loader.h"),
            include_str!("../os_bridge/gfx3d_glb_loader.h"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/gfx3d_glb_loader.c"),
            include_str!("../os_bridge/gfx3d_glb_loader.c"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/cgltf.h"),
            include_str!("../os_bridge/cgltf.h"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/stb_image.h"),
            include_str!("../os_bridge/stb_image.h"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/audio.aware"),
            include_str!("../os_bridge/audio.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/net.aware"),
            include_str!("../os_bridge/net.aware"),
        )
        .unwrap();
        fs::write(dir.join("bridge.lock"), include_str!("../bridge.lock")).unwrap();
        let fixture_path = dir.join("fixture.glb");
        fs::write(&fixture_path, build_test_glb_fixture()).unwrap();
        let multi_fixture_path = dir.join("multi.glb");
        fs::write(&multi_fixture_path, build_test_multi_prim_glb_fixture()).unwrap();

        let main_path = dir.join("main.aware");
        let src = format!(
            r#"
            import "os_bridge/gfx3d.aware";

            fn main() -> Int r [Display, Input, Time, OsFs] w [Display, Input, Audio, OsConsole] {{
                let backend = gfx3d_backend_name();
                os_log(backend, backend.len());
                let pre_size = gfx3d_window_width() + gfx3d_window_height();
                os_log("vk_pre_size", pre_size);
                let math_ok = (floor(-1.2) == -2.0) && (abs(tan(0.0)) < 0.0001) && (atan2(0.0, -1.0) > 3.14);
                if (math_ok) {{
                    os_log("vk_math_ok", 1);
                }} else {{
                    os_log("vk_math_ok", 0);
                }}
                let ok = gfx3d_open("Aware Vulkan 1.4 Smoke", 320, 200);
                if (ok == 0) {{
                    os_log("vk_context_unavailable", 0);
                    return 0;
                }}
                let ver = gfx3d_version_string();
                os_log(ver, ver.len());
                let win_w = gfx3d_window_width();
                let win_h = gfx3d_window_height();
                os_log("vk_win_w", win_w);
                os_log("vk_win_h", win_h);
                let rel_on = gfx3d_set_relative_mouse(true);
                let rel_off = gfx3d_set_relative_mouse(false);
                if (rel_on && rel_off) {{
                    os_log("vk_rel_toggled", 1);
                }} else {{
                    os_log("vk_rel_toggled", 0);
                }}

                let verts = [
                   -0.5, -0.5, 0.0,  0.0, 0.0, 1.0,  1.0, 1.0, 1.0,  0.0, 0.0,
                    0.5, -0.5, 0.0,  0.0, 0.0, 1.0,  1.0, 1.0, 1.0,  1.0, 0.0,
                    0.5,  0.5, 0.0,  0.0, 0.0, 1.0,  1.0, 1.0, 1.0,  1.0, 1.0,
                   -0.5,  0.5, 0.0,  0.0, 0.0, 1.0,  1.0, 1.0, 1.0,  0.0, 1.0
                ];
                let idx = [0, 1, 2, 0, 2, 3];
                let checker = [
                    255, 255, 255, 255,   30,  30,  30, 255,
                     30,  30,  30, 255,  255, 255, 255, 255
                ];
                let model = [
                    1.0, 0.0, 0.0, 0.0,
                    0.0, 1.0, 0.0, 0.0,
                    0.0, 0.0, 1.0, 0.0,
                    0.0, 0.0, 0.0, 1.0
                ];
                let mesh = gfx3d_mesh_create(verts, idx);
                let tex = gfx3d_texture_create(checker, 2, 2);
                let glb_mesh = gfx3d_load_glb_mesh("{fixture}");
                let glb_tex = gfx3d_load_glb_texture("{fixture}");
                let multi_count = gfx3d_glb_primitive_count("{multi}");
                let doc = gfx3d_glb_open("{multi}");
                let doc_count = gfx3d_glb_doc_primitive_count(doc);
                let m0 = gfx3d_glb_doc_load_mesh(doc, 0);
                let t0 = gfx3d_glb_doc_load_texture(doc, 0);
                let m1 = gfx3d_glb_doc_load_mesh(doc, 1);
                let t1 = gfx3d_glb_doc_load_texture(doc, 1);
                let m2 = gfx3d_glb_doc_load_mesh(doc, 2);
                let t2 = gfx3d_glb_doc_load_texture(doc, 2);
                let oob_hi = gfx3d_glb_doc_load_mesh(doc, 99);
                let oob_lo = gfx3d_glb_doc_load_texture(doc, -1);
                gfx3d_glb_close(doc);
                let bad_doc = gfx3d_glb_doc_primitive_count(99);
                gfx3d_glb_close(99);
                let missing_glb = gfx3d_load_glb_mesh("/nonexistent/aware_missing_fixture.glb");
                os_log("glb_loaded", glb_mesh + glb_tex);
                os_log("multi_count", multi_count);
                os_log("doc_count", doc_count);
                os_log("doc_tex_dedup", t0 - t1);
                os_log("multi_t2_fallback", t2);
                os_log("multi_oob", oob_hi + oob_lo + bad_doc);
                os_log("glb_missing", missing_glb);
                gfx3d_set_camera(0.0, 0.0, 3.0, 0.0, 0.0, 0.0, 60.0, 0.1, 100.0);
                gfx3d_set_light(-0.5, -1.0, -0.5, 1.0, 0.98, 0.95);
                gfx3d_set_ambient(0.05, 0.05, 0.12);
                gfx3d_set_ambient(-0.2, 0.05, 0.12);
                gfx3d_point_light_set(0, -2.5, 1.0, 2.0, 1.0, 0.2, 0.2, 2.5, 8.0);
                gfx3d_point_light_set(1,  2.5, 1.0, 2.0, 0.2, 0.4, 1.0, 2.5, 8.0);
                gfx3d_point_light_set(2,  0.0, 3.0, 1.0, 1.0, 0.9, 0.5, -1.0, -2.0);
                gfx3d_point_light_set(-1, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 5.0);
                gfx3d_point_light_set(8,  0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 5.0);
                gfx3d_point_light_disable(-1);
                gfx3d_point_light_disable(8);

                let dt = gfx3d_time_delta();
                let t0_us = gfx3d_time_ticks_us();
                let esc_down = gfx3d_key_down(KEY_ESCAPE) + gfx3d_key_down(KEY_W) + gfx3d_key_down(KEY_LSHIFT)
                    + gfx3d_key_down(KEY_1) + gfx3d_key_down(KEY_5) + gfx3d_key_down(KEY_9) + gfx3d_key_down(KEY_0);
                let quit = gfx3d_poll_event();
                let mdx = gfx3d_mouse_dx();
                let mdy = gfx3d_mouse_dy();
                if (quit == 0 && mdx == 0.0 && mdy == 0.0 && esc_down >= 0 && mesh >= 0 && tex >= 1 && glb_mesh >= 0 && glb_tex >= 1 && m0 >= 0 && t0 >= 1 && m1 >= 0 && t1 == t0 && m2 >= 0 && t2 == 0) {{
                    gfx3d_begin_frame(0.05, 0.08, 0.12);
                    gfx3d_bind_texture(tex);
                    gfx3d_draw_mesh(mesh, model);
                    gfx3d_bind_texture(glb_tex);
                    gfx3d_draw_mesh(glb_mesh, model);
                    gfx3d_bind_texture(t0);
                    gfx3d_draw_mesh(m0, model);
                    gfx3d_bind_texture(t1);
                    gfx3d_draw_mesh(m1, model);
                    gfx3d_bind_texture(t2);
                    gfx3d_draw_mesh(m2, model);
                    gfx3d_point_light_disable(1);
                    gfx3d_bind_texture(0);
                    gfx3d_draw_mesh_trs(mesh, 0.0, 0.0, -1.0, 0.0, dt, 0.0, 1.0, 1.0, 1.0);
                    gfx3d_point_lights_clear();
                    gfx3d_draw_mesh(mesh, model);
                    gfx3d_bind_texture(-1);
                    gfx3d_bind_texture(999);
                    // Trigger invalid mesh handle diagnostic loudly on stderr
                    gfx3d_draw_mesh(999, model);
                    gfx3d_end_frame();
                    let elapsed_us = gfx3d_time_ticks_us() - t0_us;
                    os_log("vk_frame_us", elapsed_us);
                    for churn_i in 0..8 {{
                        if (churn_i == 4) {{
                            gfx3d_shadows_set_enabled(1);
                            gfx3d_shadows_set_center(1.5, 0.0, -2.0);
                            gfx3d_shadows_set_bounds(-5.0, 0.0, -1.0);
                            gfx3d_shadows_set_bounds(12.0, 0.5, 40.0);
                            gfx3d_shadows_set_bias(0.002);
                            gfx3d_audio_beep(440.0, 10);
                        }}
                        let cm = gfx3d_mesh_create(verts, idx);
                        let ct = gfx3d_texture_create(checker, 2, 2);
                        gfx3d_begin_frame(0.04, 0.06, 0.10);
                        gfx3d_bind_texture(ct);
                        gfx3d_draw_mesh_trs_tinted(cm, 0.0, 0.0, 0.0, 0.0, (churn_i as Float) * 0.1, 0.0, 1.0, 1.0, 1.0, 1.0, 0.4, 0.4, 0.85);
                        let ct_mid = gfx3d_texture_create(checker, 2, 2);
                        gfx3d_bind_texture(ct_mid);
                        gfx3d_shadows_set_cast(0);
                        gfx3d_set_unlit(true);
                        gfx3d_clear_depth();
                        gfx3d_draw_mesh_trs_tinted(cm, 0.0, 0.0, -0.5, 0.0, (churn_i as Float) * 0.2, 0.0, 0.8, 0.8, 0.8, 1.0, 1.0, 0.6, 1.0);
                        gfx3d_set_unlit(false);
                        gfx3d_shadows_set_cast(1);
                        gfx3d_mesh_destroy(cm);
                        gfx3d_texture_destroy(ct);
                        gfx3d_texture_destroy(ct_mid);
                        gfx3d_draw_rect(12.0, 12.0, 120.0, 18.0, 0.1, 0.8, 0.3, 0.85);
                        gfx3d_draw_line(152.0, 120.0, 168.0, 120.0, 1.0, 1.0, 1.0, 0.9);
                        gfx3d_draw_line(160.0, 112.0, 160.0, 128.0, 1.0, 1.0, 1.0, 0.9);
                        gfx3d_draw_text("HP: 100\nAMMO: 24", 16.0, 36.0, 2.0, 1.0, 0.95, 0.8, 1.0);
                        gfx3d_end_frame();
                    }}
                    gfx3d_shadows_set_enabled(0);
                    os_println("vk_plain_println_ok");
                    os_log("vk_frame_rendered", 1);
                }}
                gfx3d_texture_destroy(t2);
                gfx3d_texture_destroy(t1);
                gfx3d_texture_destroy(t0);
                gfx3d_texture_destroy(0);
                gfx3d_texture_destroy(-1);
                gfx3d_texture_destroy(999);
                gfx3d_texture_destroy(glb_tex);
                gfx3d_texture_destroy(tex);
                gfx3d_mesh_destroy(-1);
                gfx3d_mesh_destroy(m2);
                gfx3d_mesh_destroy(m1);
                gfx3d_mesh_destroy(m0);
                gfx3d_mesh_destroy(glb_mesh);
                gfx3d_mesh_destroy(mesh);
                gfx3d_close();
                return 0;
            }}
        "#,
            fixture = fixture_path.display(),
            multi = multi_fixture_path.display()
        );
        let src = src.as_str();
        fs::write(&main_path, src).unwrap();

        let audited = crate::audit::audit_project_file(&main_path, &parse(src))
            .expect("gfx3d Vulkan 1.4 program should pass Stage 3");
        assert!(
            program_uses_gfx3d(
                &audited.merged_program,
                &audited.imported_files,
                &audited.bridge_modules,
                &[],
            ),
            "program_uses_gfx3d must detect os_bridge/gfx3d.aware automatically"
        );

        let c_code = generate_c_with_file(
            "main.aware",
            &audited.merged_program,
            &audited.bridge_modules,
            TargetPlatform::LinuxX86_64,
        )
        .expect("gfx3d C11 codegen should succeed");

        let bin_path = dir.join("gfx3d_vk_smoke");
        // Zero manual `-lvulkan` or `-lSDL3` flags: auto-linked via `requires_gfx3d` + `Gfx3dBackend::Vulkan`.
        let opts = BuildOptions {
            extra_c_sources: vec![
                dir.join("os_bridge/gfx3d_vk_bridge.c"),
                dir.join("os_bridge/gfx3d_glb_loader.c"),
            ],
            extra_include_dirs: vec![dir.join("os_bridge")],
            extra_link_flags: vec!["-Werror".to_string(), "-pedantic".to_string()],
            requires_gfx3d: true,
            gfx3d_backend: Gfx3dBackend::Vulkan,
            ..Default::default()
        };
        compile_c_to_binary_with_options(
            &c_code,
            &bin_path,
            None,
            TargetPlatform::LinuxX86_64,
            &opts,
        )
        .expect("gfx3d Vulkan 1.4 bridge must compile and link cleanly with -Werror -pedantic");

        let run_out = Command::new(&bin_path)
            .env("SDL_VIDEODRIVER", "dummy")
            .output()
            .expect("failed to run gfx3d Vulkan smoke binary");
        let _ = fs::remove_dir_all(&dir);
        assert!(
            run_out.status.success(),
            "gfx3d Vulkan smoke binary failed: stderr={}",
            String::from_utf8_lossy(&run_out.stderr)
        );
        let stdout = String::from_utf8_lossy(&run_out.stdout);
        let stderr = String::from_utf8_lossy(&run_out.stderr);
        assert!(
            stdout.contains("[aware] Vulkan 1.4: 10"),
            "expected backend name 'Vulkan 1.4', got:\n{stdout}"
        );
        if stdout.contains("[aware] vk_frame_rendered: 1") {
            assert!(
                stdout.contains("[aware] vk_pre_size: 0")
                    && stdout.contains("[aware] vk_math_ok: 1")
                    && stdout.contains("[aware] vk_win_w: 320")
                    && stdout.contains("[aware] vk_win_h: 200"),
                "expected Vulkan window dimensions 0 before open and 320x200 when open, got:\n{stdout}"
            );
            assert!(
                stdout.contains("[aware] Vulkan "),
                "expected Vulkan version string in stdout, got:\n{stdout}"
            );
            assert!(
                stdout.contains("[aware] multi_count: 3")
                    && stdout.contains("[aware] doc_count: 3")
                    && stdout.contains("[aware] doc_tex_dedup: 0")
                    && stdout.contains("[aware] multi_t2_fallback: 0")
                    && stdout.contains("[aware] multi_oob: -3"),
                "expected 3-primitive GLB count=3, deduped tex diff=0, fallback=0, and OOB=-3, got:\n{stdout}"
            );
            assert!(
                stderr.contains("prim_index 99 out of range")
                    && stderr.contains("prim_index -1 out of range")
                    && stderr.contains("invalid or closed doc handle 99"),
                "expected out-of-range prim_index and invalid doc handle 99 diagnostics on stderr, got:\n{stderr}"
            );
            assert!(
                stdout.contains("[aware] glb_missing: -1"),
                "expected missing GLB to return -1, got:\n{stdout}"
            );
            assert!(
                stderr.contains("aware_missing_fixture.glb") && stderr.contains("file_not_found"),
                "expected missing GLB diagnostic on stderr, got:\n{stderr}"
            );
            assert!(
                stderr.contains("invalid mesh handle 999"),
                "expected invalid mesh handle 999 diagnostic on stderr, got:\n{stderr}"
            );
            assert!(
                stderr.contains("gfx3d_mesh_destroy invalid mesh handle -1"),
                "expected invalid mesh handle -1 diagnostic on stderr, got:\n{stderr}"
            );
            assert!(
                stdout.lines().any(|line| line == "vk_plain_println_ok"),
                "expected exact os_println line without [aware] prefix, got:\n{stdout}"
            );
            assert!(
                stderr.contains("invalid texture handle 999"),
                "expected invalid texture handle 999 diagnostic on stderr, got:\n{stderr}"
            );
            assert!(
                !stderr.contains("gfx3d_texture_destroy invalid texture handle 0"),
                "gfx3d_texture_destroy(0) must be a silent no-op, got:\n{stderr}"
            );
            assert!(
                stderr.contains("gfx3d_texture_destroy invalid texture handle -1")
                    && stderr.contains("gfx3d_texture_destroy invalid texture handle 999"),
                "expected invalid texture handle -1 and 999 diagnostics on stderr, got:\n{stderr}"
            );
            assert!(
                !stderr.contains("COLOR_0"),
                "missing optional COLOR_0 must not emit a warning on stderr, got:\n{stderr}"
            );
            assert!(
                stderr.contains("gfx3d_point_light_set invalid light index -1")
                    && stderr.contains("gfx3d_point_light_set invalid light index 8")
                    && stderr.contains("gfx3d_point_light_disable invalid light index -1")
                    && stderr.contains("gfx3d_point_light_disable invalid light index 8")
                    && stderr.contains("gfx3d_shadows_set_bounds invalid bounds"),
                "expected invalid point light index and shadow bounds diagnostics on stderr, got:\n{stderr}"
            );
        }
    }

    #[test]
    fn codegen_swappable_test_bridge_mock_executes_and_unwinds_cleanly() {
        let dir = env::temp_dir().join(format!("awarec_codegen_mock_{}", process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("os_bridge")).unwrap();
        fs::write(dir.join("os_bridge/io.aware"), include_str!("../os_bridge/io.aware")).unwrap();
        fs::write(dir.join("os_bridge/fs.aware"), include_str!("../os_bridge/fs.aware")).unwrap();
        fs::write(dir.join("os_bridge/proc.aware"), include_str!("../os_bridge/proc.aware")).unwrap();
        fs::write(dir.join("os_bridge/sdl3.aware"), include_str!("../os_bridge/sdl3.aware")).unwrap();
        fs::write(dir.join("os_bridge/gfx3d.aware"), include_str!("../os_bridge/gfx3d.aware")).unwrap();
        fs::write(
            dir.join("os_bridge/audio.aware"),
            include_str!("../os_bridge/audio.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/net.aware"),
            include_str!("../os_bridge/net.aware"),
        )
        .unwrap();
        fs::write(dir.join("bridge.lock"), include_str!("../bridge.lock")).unwrap();

        // 1. Production build without `mock`: verify zero `aware_mock_` indirection in C11.
        let prod_src = r#"
            import "os_bridge/fs.aware";

            fn check_path(p: String) -> Bool r [OsFs] w [] {
                return fs_exists(p);
            }

            fn main() -> Int r [OsFs] w [] {
                if (check_path("/nonexistent_aware_path_12345")) {
                    return 1;
                }
                return 0;
            }
        "#;
        let prod_path = dir.join("prod.aware");
        fs::write(&prod_path, prod_src).unwrap();
        let prod_tokens = Lexer::new(prod_src).tokenize().unwrap();
        let prod_prog = Parser::new(prod_tokens).parse_program().unwrap();
        let prod_audited =
            crate::audit::audit_project_file_with_options(&prod_path, &prod_prog, false)
                .expect("production file should audit cleanly");
        let prod_c = generate_c_with_files(
            "prod.aware",
            &prod_audited.fn_source_files,
            &prod_audited.merged_program,
            &prod_audited.bridge_modules,
            TargetPlatform::LinuxX86_64,
        )
        .expect("production codegen should succeed");
        assert!(
            prod_c.contains("aware_fn_fs_exists("),
            "expected direct bridge call in production C11"
        );
        assert!(
            !prod_c.contains("aware_mock_") && !prod_c.contains("AwareMockFn_"),
            "production C11 must have zero mock dispatch overhead"
        );

        // 2. Test build with `mock`: verify stubbing, nested restore, early return restore,
        //    loop break restore, and `try skip` longjmp restore under -Wall -Wextra -Wpedantic -Werror.
        let test_src = r#"
            import "os_bridge/fs.aware";
            import "os_bridge/io.aware";

            comp FakeFs {
                hits: Int,
            }

            fn stub_exists_true(path: String) -> Bool r [FakeFs] w [FakeFs] {
                FakeFs[0].hits = FakeFs[0].hits + path.len();
                return true;
            }

            fn stub_exists_false_heavy(path: String) -> Bool r [FakeFs] w [FakeFs] {
                FakeFs[0].hits = FakeFs[0].hits + path.len() * 10;
                return false;
            }

            fn stub_read_ok(path: String) -> String r [FakeFs] w [FakeFs] {
                FakeFs[0].hits = FakeFs[0].hits + path.len();
                return "mock_data_42";
            }

            fn prod_probe(p: String) -> Bool r [OsFs] w [] {
                return fs_exists(p);
            }

            fn early_return_under_mock() -> Bool r [FakeFs, OsFs] w [FakeFs] {
                mock (fs_exists => stub_exists_true) {
                    return prod_probe("ab");
                }
            }

            fn main() -> Int r [FakeFs, OsFs] w [FakeFs, OsConsole] {
                FakeFs[0].hits = 0;

                // Unmocked call hits real bridge (missing path => false)
                if (prod_probe("/definitely_missing_aware_mock_test_file")) {
                    return 1;
                }

                // Scoped + nested mock
                mock (fs_exists => stub_exists_true, fs_read => stub_read_ok) {
                    let a = prod_probe("abcd");
                    let txt = fs_read("xy");
                    if (!a || txt != "mock_data_42") {
                        return 2;
                    }
                    mock (fs_exists => stub_exists_false_heavy) {
                        if (prod_probe("z")) {
                            return 3;
                        }
                    }
                    // Restored to outer stub_exists_true
                    if (!prod_probe("p")) {
                        return 4;
                    }
                }

                // Restored to unmocked after scope exit
                if (prod_probe("/definitely_missing_aware_mock_test_file")) {
                    return 5;
                }

                // Early return unwind restores handler
                if (!early_return_under_mock()) {
                    return 6;
                }
                if (prod_probe("/definitely_missing_aware_mock_test_file")) {
                    return 7;
                }

                // Loop break unwind restores handler
                for i in 0..3 {
                    mock (fs_exists => stub_exists_true) {
                        if (i == 0 && prod_probe("k")) {
                            break;
                        }
                    }
                }
                if (prod_probe("/definitely_missing_aware_mock_test_file")) {
                    return 8;
                }

                // try skip longjmp unwind restores handler
                try skip (FakeFs) {
                    mock (fs_exists => stub_exists_true) {
                        FakeFs[0].hits = FakeFs[0].hits + 1;
                        fail "abort_inside_mock";
                    }
                }
                if (prod_probe("/definitely_missing_aware_mock_test_file")) {
                    return 9;
                }

                os_log("mock_hits", FakeFs[0].hits);
                return 0;
            }
        "#;
        let test_path = dir.join("test_mock.aware");
        fs::write(&test_path, test_src).unwrap();
        let test_tokens = Lexer::new(test_src).tokenize().unwrap();
        let test_prog = Parser::new(test_tokens).parse_program().unwrap();
        let test_audited =
            crate::audit::audit_project_file_with_options(&test_path, &test_prog, true)
                .expect("test mock program should pass Stage 3 in test mode");
        let test_c = generate_c_with_files(
            "test_mock.aware",
            &test_audited.fn_source_files,
            &test_audited.merged_program,
            &test_audited.bridge_modules,
            TargetPlatform::LinuxX86_64,
        )
        .expect("test mock codegen should succeed");

        let bin_path = dir.join("test_mock_bin");
        compile_c_to_binary_with_options(
            &test_c,
            &bin_path,
            None,
            TargetPlatform::LinuxX86_64,
            &BuildOptions::default(),
        )
        .expect("generated mock C11 must compile cleanly under -Wall -Wextra -Wpedantic -Werror");

        let out = Command::new(&bin_path)
            .output()
            .expect("failed to execute mock test binary");
        let _ = fs::remove_dir_all(&dir);
        assert!(
            out.status.success(),
            "mock test binary exited {:?}\nstdout: {}\nstderr: {}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        // Hits: "abcd"(4) + "xy"(2) + "z"*10(10) + "p"(1) + "ab"(2) + "k"(1) + 1 = 21
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("[aware] mock_hits: 21"),
            "expected '[aware] mock_hits: 21', got:\n{stdout}"
        );
    }

    #[test]
    fn codegen_forall_property_tests_shrink_deterministically_and_zero_prod_overhead() {
        let dir = env::temp_dir().join(format!("awarec_codegen_forall_{}", process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("os_bridge")).unwrap();
        fs::write(dir.join("os_bridge/io.aware"), include_str!("../os_bridge/io.aware")).unwrap();
        fs::write(dir.join("os_bridge/fs.aware"), include_str!("../os_bridge/fs.aware")).unwrap();
        fs::write(dir.join("os_bridge/proc.aware"), include_str!("../os_bridge/proc.aware")).unwrap();
        fs::write(dir.join("os_bridge/sdl3.aware"), include_str!("../os_bridge/sdl3.aware")).unwrap();
        fs::write(dir.join("os_bridge/gfx3d.aware"), include_str!("../os_bridge/gfx3d.aware")).unwrap();
        fs::write(
            dir.join("os_bridge/audio.aware"),
            include_str!("../os_bridge/audio.aware"),
        )
        .unwrap();
        fs::write(
            dir.join("os_bridge/net.aware"),
            include_str!("../os_bridge/net.aware"),
        )
        .unwrap();
        fs::write(dir.join("bridge.lock"), include_str!("../bridge.lock")).unwrap();

        // 1. Production build without `forall`: verify zero PRNG / shrinker code in C11.
        let prod_src = r#"
            fn add(a: Int, b: Int) -> Int r [] w [] {
                return a + b;
            }
            fn main() -> Int r [] w [] {
                return add(2, 3) - 5;
            }
        "#;
        let prod_path = dir.join("prod.aware");
        fs::write(&prod_path, prod_src).unwrap();
        let prod_prog = Parser::new(Lexer::new(prod_src).tokenize().unwrap())
            .parse_program()
            .unwrap();
        let prod_audited =
            crate::audit::audit_project_file_with_options(&prod_path, &prod_prog, false).unwrap();
        let prod_c = generate_c_with_options(
            "prod.aware",
            &prod_audited.fn_source_files,
            &prod_audited.merged_program,
            &prod_audited.bridge_modules,
            TargetPlatform::LinuxX86_64,
            None,
        )
        .unwrap();
        assert!(
            !prod_c.contains("aware_prop_") && !prod_c.contains("splitmix64"),
            "production build must emit zero PRNG or shrinker code"
        );

        // 2. Passing property test over Int, Float, Bool composed with `mock (...)`
        let pass_src = r#"
            import "os_bridge/fs.aware";

            comp CheckCount {
                calls: Int,
            }

            fn fake_exists(path: String) -> Bool r [CheckCount] w [CheckCount] {
                CheckCount[0].calls = CheckCount[0].calls + path.len();
                return true;
            }

            fn main() -> Int r [CheckCount, OsFs] w [CheckCount] {
                CheckCount[0].calls = 0;
                let mut observed = 0;
                forall (x: Int, y: Float, flag: Bool) runs = 80, seed = 99 {
                    observed += 1;
                    assert(x + 0 == x);
                    assert(abs(x) >= 0);
                    mock (fs_exists => fake_exists) {
                        if (flag && !fs_exists("a")) {
                            return false;
                        }
                    }
                    return (y + 0.0) == y;
                }
                if (observed != 80 || CheckCount[0].calls <= 0) {
                    return 1;
                }
                return 0;
            }
        "#;
        let pass_path = dir.join("pass_prop.aware");
        fs::write(&pass_path, pass_src).unwrap();
        let pass_prog = Parser::new(Lexer::new(pass_src).tokenize().unwrap())
            .parse_program()
            .unwrap();
        let pass_audited =
            crate::audit::audit_project_file_with_options(&pass_path, &pass_prog, true).unwrap();
        let pass_c = generate_c_with_options(
            "pass_prop.aware",
            &pass_audited.fn_source_files,
            &pass_audited.merged_program,
            &pass_audited.bridge_modules,
            TargetPlatform::LinuxX86_64,
            None,
        )
        .unwrap();
        let pass_bin = dir.join("pass_prop_bin");
        compile_c_to_binary_with_options(
            &pass_c,
            &pass_bin,
            None,
            TargetPlatform::LinuxX86_64,
            &BuildOptions::default(),
        )
        .expect("passing forall C11 must compile cleanly under -Wall -Wextra -Wpedantic -Werror");
        let pass_out = Command::new(&pass_bin).output().unwrap();
        assert!(
            pass_out.status.success(),
            "passing forall binary failed: stderr={}",
            String::from_utf8_lossy(&pass_out.stderr)
        );

        // 3. Failing property test (Int + Int + Bool): shrinks deterministically to x = 50, y = 0, b = false
        let fail_src = r#"
            fn main() -> Int r [] w [] {
                forall (x: Int, y: Int, b: Bool) runs = 200 {
                    if (b && y == 99999999) {
                        return true;
                    }
                    return x < 50;
                }
                return 0;
            }
        "#;
        let fail_path = dir.join("fail_prop.aware");
        fs::write(&fail_path, fail_src).unwrap();
        let fail_prog = Parser::new(Lexer::new(fail_src).tokenize().unwrap())
            .parse_program()
            .unwrap();
        let fail_audited =
            crate::audit::audit_project_file_with_options(&fail_path, &fail_prog, true).unwrap();
        let fail_c = generate_c_with_options(
            "fail_prop.aware",
            &fail_audited.fn_source_files,
            &fail_audited.merged_program,
            &fail_audited.bridge_modules,
            TargetPlatform::LinuxX86_64,
            Some(20260420),
        )
        .unwrap();
        let fail_bin = dir.join("fail_prop_bin");
        compile_c_to_binary_with_options(
            &fail_c,
            &fail_bin,
            None,
            TargetPlatform::LinuxX86_64,
            &BuildOptions::default(),
        )
        .expect("failing forall C11 must compile cleanly under -Wall -Wextra -Wpedantic -Werror");

        let run1 = Command::new(&fail_bin).output().unwrap();
        let run2 = Command::new(&fail_bin).output().unwrap();
        assert!(!run1.status.success(), "failing forall must exit non-zero");
        assert_eq!(
            run1.stderr, run2.stderr,
            "same seed must reproduce byte-for-byte identical shrunk failure output"
        );
        let stderr = String::from_utf8_lossy(&run1.stderr);
        assert!(
            stderr.contains("seed=20260420")
                && stderr.contains("reason:   returned false")
                && stderr.contains("shrunk:   x = 50, y = 0, b = false")
                && stderr.contains("replay:   awarec test --seed=20260420"),
            "expected minimal shrunk counterexample (x=50, y=0, b=false), got:\n{stderr}"
        );

        // 4. Failing Float property via `assert(f < 25.0, "float too big")` shrinks to `f = 25`
        let float_fail_src = r#"
            fn main() -> Int r [] w [] {
                forall (f: Float) runs = 200 {
                    assert(f < 25.0, "float too big");
                }
                return 0;
            }
        "#;
        let float_fail_path = dir.join("float_fail.aware");
        fs::write(&float_fail_path, float_fail_src).unwrap();
        let float_prog = Parser::new(Lexer::new(float_fail_src).tokenize().unwrap())
            .parse_program()
            .unwrap();
        let float_audited =
            crate::audit::audit_project_file_with_options(&float_fail_path, &float_prog, true)
                .unwrap();
        let float_c = generate_c_with_options(
            "float_fail.aware",
            &float_audited.fn_source_files,
            &float_audited.merged_program,
            &float_audited.bridge_modules,
            TargetPlatform::LinuxX86_64,
            Some(777),
        )
        .unwrap();
        let float_bin = dir.join("float_fail_bin");
        compile_c_to_binary_with_options(
            &float_c,
            &float_bin,
            None,
            TargetPlatform::LinuxX86_64,
            &BuildOptions::default(),
        )
        .unwrap();
        let float_out = Command::new(&float_bin).output().unwrap();
        assert!(!float_out.status.success());
        let float_stderr = String::from_utf8_lossy(&float_out.stderr);
        assert!(
            float_stderr.contains("reason:   float too big")
                && float_stderr.contains("shrunk:   f = 25\n")
                && float_stderr.contains("seed=777"),
            "expected Float shrink to f = 25 with assert reason, got:\n{float_stderr}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn emits_normalized_line_directives_for_windows_style_paths() {
        let src = "fn main() -> Int r [] w [] {\n    let x = 7;\n    return x;\n}\n";
        let prog = Parser::new(Lexer::new(src).tokenize().unwrap())
            .parse_program()
            .unwrap();
        let c = generate_c_with_file(
            "game\\player.aware",
            &prog,
            &[],
            TargetPlatform::WindowsX86_64,
        )
        .unwrap();
        assert!(
            c.contains("#define AWARE_SOURCE_FILE \"game/player.aware\""),
            "expected normalized AWARE_SOURCE_FILE macro"
        );
        assert!(
            c.contains("#line 1 \"game/player.aware\"")
                && c.contains("#line 2 \"game/player.aware\"")
                && c.contains("#line 3 \"game/player.aware\""),
            "expected normalized #line directives in C11 output:\n{}",
            c.lines()
                .filter(|l| l.starts_with("#line "))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
}
