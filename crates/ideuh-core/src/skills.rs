//! Skills vus par Claude dans un projet : ceux livrés avec IDEuh, ceux de l'utilisateur, du projet
//! et des plugins. Inventaire, lecture et écriture.
//!
//! L'interface désigne un skill par son identifiant d'inventaire (`ideuh:<nom>`, `user:<dossier>`,
//! `project:<dossier>`, `plugin:<plugin>:<dossier>`), jamais par un chemin.
//!
//! La version d'un skill livré modifiée par l'utilisateur est gardée à part, dans le dossier de
//! configuration d'IDEuh (`skills/<nom>/SKILL.md`), à côté de l'empreinte de la version livrée dont
//! elle part (`shipped.sha256`). Seul [`SkillDirs::revert`] la supprime ; [`SkillDirs::keep_mine`]
//! rattache la modification à la version livrée actuelle.

use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::claude_cli::{first_line, frontmatter, installed_plugins, plugin_install_paths, skill_files};
use crate::core::Core;
use crate::error::{Error, Result, blocking};
use crate::fs::{MAX_EDITABLE_SIZE, follow_links, write_text_atomic};
use crate::guard;
use crate::platform::{Canonicalize, Slash};

/// Skill livré avec IDEuh, embarqué dans le programme.
pub struct Shipped {
    pub name: &'static str,
    pub content: &'static str,
}

/// Pour livrer un skill de plus : `skills/<nom>/SKILL.md`, et une ligne ici.
pub const SHIPPED: &[Shipped] = &[Shipped {
    name: "ideuh",
    content: include_str!("skills/ideuh/SKILL.md"),
}];

/// Fichier de l'empreinte de la version livrée dont part la version de l'utilisateur.
const BASE_FILE: &str = "shipped.sha256";

/// Une seule écriture à la fois : la vérification de l'empreinte et l'écriture vont ensemble.
static WRITING: Mutex<()> = Mutex::new(());

impl Shipped {
    fn user_dir(&self, config: &Path) -> PathBuf {
        config.join("skills").join(self.name)
    }

    fn user_file(&self, config: &Path) -> PathBuf {
        self.user_dir(config).join("SKILL.md")
    }

    /// Texte donné à Claude : la version de l'utilisateur si son en-tête est valide, sinon la
    /// version livrée.
    pub(crate) fn effective(&self, config: Option<&Path>) -> String {
        config
            .and_then(|c| read_text(&self.user_file(c)).ok())
            .filter(|text| valid_header(text))
            .unwrap_or_else(|| self.content.to_string())
    }
}

/// En-tête d'un `SKILL.md`, et le texte qui le suit (la fin de celui donné).
pub struct Header<'a> {
    pub name: Option<String>,
    pub description: Option<String>,
    pub body: &'a str,
}

impl Header<'_> {
    /// Sans `name` ou `description`, Claude ne sait pas quand se servir du skill.
    pub fn is_valid(&self) -> bool {
        self.name.is_some() && self.description.is_some()
    }
}

pub fn header(text: &str) -> Header<'_> {
    let (mut meta, body) = frontmatter(text);
    let mut take = |key| meta.remove(key).filter(|v| !v.is_empty());
    Header {
        name: take("name"),
        description: take("description"),
        body,
    }
}

fn valid_header(text: &str) -> bool {
    header(text).is_valid()
}

/// Empreinte d'un contenu (SHA-256).
pub fn content_hash(content: &[u8]) -> String {
    hex::encode(Sha256::digest(content))
}

/// Lit un fichier ordinaire de taille raisonnable (un tube ou un périphérique bloquerait).
fn read_bytes(path: &Path) -> Result<Vec<u8>> {
    let metadata = std::fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(Error::msg("SKILL.md n'est pas un fichier"));
    }
    if metadata.len() > MAX_EDITABLE_SIZE {
        return Err(Error::msg("SKILL.md trop volumineux"));
    }
    Ok(std::fs::read(path)?)
}

fn read_text(path: &Path) -> Result<String> {
    String::from_utf8(read_bytes(path)?).map_err(|_| Error::msg("SKILL.md : texte non UTF-8"))
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum SkillOrigin {
    Ideuh,
    User,
    Project,
    Plugin { name: String },
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkillEntry {
    pub id: String,
    pub name: String,
    pub description: String,
    pub origin: SkillOrigin,
    /// Absent pour un skill livré non modifié : il n'a pas de fichier.
    pub path: Option<String>,
    pub editable: bool,
    /// Skill d'IDEuh : l'utilisateur en a sa version.
    pub modified: bool,
    /// Skill d'IDEuh modifié : [`SkillDirs::revert`] est accepté.
    pub revertible: bool,
    /// Skill d'IDEuh modifié : la version livrée a changé depuis celle dont part la modification.
    pub update_available: bool,
    /// Skill de l'utilisateur ou du projet portant le nom d'un skill livré : Claude voit les deux.
    pub duplicates_shipped: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SkillText {
    pub content: String,
    /// À rendre à l'écriture : elle est refusée si le contenu a changé depuis.
    pub hash: String,
}

impl SkillText {
    fn new(content: String) -> Self {
        let hash = content_hash(content.as_bytes());
        Self { content, hash }
    }
}

/// Dossiers où sont les skills d'un projet.
#[derive(Debug, Clone)]
pub struct SkillDirs {
    /// Dossier de Claude (`~/.claude`, ou `CLAUDE_CONFIG_DIR`).
    pub claude: Option<PathBuf>,
    /// Dossier de configuration d'IDEuh.
    pub config: Option<PathBuf>,
    /// Racine du projet.
    pub root: PathBuf,
}

impl SkillDirs {
    fn of(core: &Core, root: &str) -> Result<Self> {
        Ok(Self {
            claude: core.paths.claude.clone(),
            config: core.paths.config_dir().ok().map(Path::to_path_buf),
            root: guard::check(core, root)?,
        })
    }

    /// Inventaire : IDEuh, projet, utilisateur puis plugins. Un skill abîmé y figure avec son
    /// erreur.
    pub fn list(&self) -> Vec<SkillEntry> {
        let mut out: Vec<SkillEntry> = SHIPPED.iter().map(|s| self.shipped_entry(s)).collect();
        let project = self.root.join(".claude/skills");
        let plugins = self.plugin_roots();
        self.scan(&project, "project", SkillOrigin::Project, &plugins, &mut out);
        if let Some(claude) = &self.claude {
            let user = claude.join("skills");
            self.scan(&user, "user", SkillOrigin::User, &plugins, &mut out);
            for (name, path) in installed_plugins(claude) {
                let prefix = format!("plugin:{name}");
                let origin = SkillOrigin::Plugin { name };
                self.scan(&path.join("skills"), &prefix, origin, &plugins, &mut out);
            }
        }
        out
    }

    fn shipped_entry(&self, shipped: &Shipped) -> SkillEntry {
        let mine = self
            .config
            .as_deref()
            .map(|c| (shipped.user_dir(c), shipped.user_file(c)))
            .filter(|(_, file)| file.exists());
        let mut error = None;
        let mut update_available = false;
        if let Some((dir, file)) = &mine {
            match read_text(file) {
                Ok(text) if valid_header(&text) => {}
                Ok(_) => error = Some("en-tête sans name ou description : la version livrée est utilisée".into()),
                Err(e) => error = Some(format!("{e} : la version livrée est utilisée")),
            }
            let base = std::fs::read_to_string(dir.join(BASE_FILE)).unwrap_or_default();
            update_available = base.trim() != content_hash(shipped.content.as_bytes());
        }
        let text = shipped.effective(self.config.as_deref());
        let (meta, _) = frontmatter(&text);
        SkillEntry {
            id: format!("ideuh:{}", shipped.name),
            name: shipped.name.into(),
            description: meta.get("description").cloned().unwrap_or_default(),
            origin: SkillOrigin::Ideuh,
            path: mine.as_ref().map(|(_, file)| file.slash()),
            editable: self
                .config
                .as_deref()
                .is_some_and(|c| !self.leads_to_plugin(shipped, c)),
            modified: mine.is_some(),
            revertible: mine.is_some() && !self.config.as_deref().is_some_and(|c| self.revert_refused(shipped, c)),
            update_available,
            duplicates_shipped: false,
            error,
        }
    }

    /// Dossiers des plugins, en chemin canonique : `plugins/` et chaque `installPath`, où qu'il
    /// soit.
    fn plugin_roots(&self) -> Vec<PathBuf> {
        let Some(claude) = &self.claude else {
            return Vec::new();
        };
        plugin_install_paths(claude)
            .into_iter()
            .chain([claude.join("plugins")])
            .filter_map(|path| path.canonical().ok())
            .collect()
    }

    /// La version de l'utilisateur d'un skill livré, ou son empreinte, est un lien vers un plugin
    /// installé, même si le fichier visé n'existe pas encore.
    fn leads_to_plugin(&self, shipped: &Shipped, config: &Path) -> bool {
        let plugins = self.plugin_roots();
        let files = [shipped.user_file(config), shipped.user_dir(config).join(BASE_FILE)];
        files.iter().any(|file| {
            // Des liens qui tournent en rond ne s'écrivent pas : rien à protéger.
            let Ok(target) = follow_links(file) else {
                return false;
            };
            let found = target.ancestors().find_map(|path| path.canonical().ok());
            found.is_some_and(|path| plugins.iter().any(|plugin| path.starts_with(plugin)))
        })
    }

    /// Le dossier d'un skill livré est dans un plugin par un dossier parent lié : supprimer ses
    /// fichiers toucherait au plugin. Un dossier lui-même lié est seulement délié.
    fn revert_refused(&self, shipped: &Shipped, config: &Path) -> bool {
        let dir = shipped.user_dir(config);
        !is_link(&dir)
            && dir
                .canonical()
                .is_ok_and(|dir| self.plugin_roots().iter().any(|plugin| dir.starts_with(plugin)))
    }

    fn scan(&self, dir: &Path, prefix: &str, origin: SkillOrigin, plugins: &[PathBuf], out: &mut Vec<SkillEntry>) {
        for (folder, file) in skill_files(dir) {
            let mut id = format!("{prefix}:{folder}");
            // Deux plugins de même nom (places de marché différentes).
            let mut n = 1;
            while out.iter().any(|e| e.id == id) {
                n += 1;
                id = format!("{prefix}:{folder}#{n}");
            }
            let text = read_text(&file);
            let (name, description, error) = match &text {
                Ok(text) => {
                    let (meta, body) = frontmatter(text);
                    let name = meta.get("name").filter(|n| !n.is_empty()).cloned();
                    let description = meta.get("description").filter(|d| !d.is_empty()).cloned();
                    let error = meta.is_empty().then(|| "en-tête absent ou illisible".to_string());
                    (
                        name.unwrap_or_else(|| folder.clone()),
                        description.unwrap_or_else(|| first_line(body)),
                        error,
                    )
                }
                Err(e) => (folder.clone(), String::new(), Some(e.to_string())),
            };
            let own = matches!(origin, SkillOrigin::User | SkillOrigin::Project);
            out.push(SkillEntry {
                id,
                duplicates_shipped: own && SHIPPED.iter().any(|s| s.name == name || s.name == folder),
                name,
                description,
                editable: text.is_ok() && self.target(&file, &origin, plugins).is_ok(),
                origin: origin.clone(),
                path: Some(file.slash()),
                modified: false,
                revertible: false,
                update_available: false,
                error,
            });
        }
    }

    /// Fichier réellement écrit pour un skill, au bout des liens symboliques.
    fn target(&self, file: &Path, origin: &SkillOrigin, plugins: &[PathBuf]) -> Result<PathBuf> {
        if matches!(origin, SkillOrigin::Plugin { .. }) {
            return Err(plugin_refused());
        }
        let target = file.canonical()?;
        // Un lien vers un plugin installé ne le rend pas modifiable.
        if plugins.iter().any(|plugin| target.starts_with(plugin)) {
            return Err(plugin_refused());
        }
        // Un dépôt cloné peut contenir des liens : rien ne s'écrit hors du projet, ni dans `.git`.
        if *origin == SkillOrigin::Project {
            let root = self.root.canonical()?;
            let inside = target.strip_prefix(&root).is_ok_and(|rel| {
                !rel.components()
                    .any(|c| matches!(c, Component::Normal(n) if n.eq_ignore_ascii_case(".git")))
            });
            if !inside {
                return Err(Error::msg(format!(
                    "{} : lien symbolique hors du projet, écriture refusée",
                    file.display()
                )));
            }
        }
        Ok(target)
    }

    fn find(&self, id: &str) -> Option<SkillEntry> {
        self.list().into_iter().find(|e| e.id == id)
    }

    /// Texte complet d'un skill et son empreinte. Pour un skill livré modifié, la version de
    /// l'utilisateur, même si son en-tête est abîmé (pour la corriger).
    pub fn read(&self, id: &str) -> Result<SkillText> {
        let entry = self.find(id).ok_or_else(|| unknown(id))?;
        let content = match &entry.path {
            Some(path) => read_text(Path::new(path))?,
            None => shipped(id)?.content.to_string(),
        };
        Ok(SkillText::new(content))
    }

    /// Enregistre un skill lu avec l'empreinte `expected`. Refusé ([`Error::is_stale`]) s'il a
    /// changé ou disparu depuis ; toujours refusé pour un skill de plugin.
    pub fn write(&self, id: &str, content: &str, expected: &str) -> Result<SkillText> {
        if id.starts_with("plugin:") {
            return Err(plugin_refused());
        }
        let _writing = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
        if id.starts_with("ideuh:") {
            self.write_shipped(shipped(id)?, content, expected)?;
        } else if id.starts_with("user:") || id.starts_with("project:") {
            let entry = self.find(id).ok_or_else(gone)?;
            let file = PathBuf::from(entry.path.ok_or_else(gone)?);
            // Fichier disparu ou lien cassé : ce n'est pas le même refus qu'un lien interdit.
            if !file.exists() {
                return Err(gone());
            }
            let target = self.target(&file, &entry.origin, &self.plugin_roots())?;
            check_hash(&read_bytes(&target).map_err(|_| gone())?, expected)?;
            write_text_atomic(&target, content)?;
        } else {
            return Err(unknown(id));
        }
        Ok(SkillText::new(content.to_string()))
    }

    fn write_shipped(&self, shipped: &Shipped, content: &str, expected: &str) -> Result<()> {
        let config = self
            .config
            .as_deref()
            .ok_or_else(|| Error::msg("dossier introuvable : configuration"))?;
        if self.leads_to_plugin(shipped, config) {
            return Err(plugin_refused());
        }
        let dir = shipped.user_dir(config);
        let file = shipped.user_file(config);
        let modified = file.exists();
        if modified {
            check_hash(&read_bytes(&file)?, expected)?;
        } else {
            check_hash(shipped.content.as_bytes(), expected)?;
        }
        std::fs::create_dir_all(&dir)?;
        // Les enregistrements suivants partent toujours de la même version livrée.
        if !modified {
            write_text_atomic(&dir.join(BASE_FILE), &content_hash(shipped.content.as_bytes()))?;
        }
        write_text_atomic(&file, content)
    }

    /// Garde la version de l'utilisateur malgré une nouvelle version livrée : retient l'empreinte
    /// de celle-ci, sans toucher au texte.
    pub fn keep_mine(&self, id: &str) -> Result<()> {
        let shipped = shipped(id)?;
        let _writing = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
        let config = self.config.as_deref();
        let Some(config) = config.filter(|c| shipped.user_file(c).exists()) else {
            return Err(gone());
        };
        // Rien ne s'écrit dans un plugin, ni à travers le dossier, ni à travers un fichier lié.
        if self.leads_to_plugin(shipped, config) {
            return Err(plugin_refused());
        }
        let base = shipped.user_dir(config).join(BASE_FILE);
        write_text_atomic(&base, &content_hash(shipped.content.as_bytes()))
    }

    /// Revient à la version livrée : supprime la version de l'utilisateur. Jamais à travers un
    /// lien : un dossier lié est seulement délié, sa cible (plugin ou dossier de l'utilisateur)
    /// reste intacte. Refusé si un dossier parent lié mène dans un plugin.
    pub fn revert(&self, id: &str) -> Result<SkillText> {
        let shipped = shipped(id)?;
        let _writing = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(config) = &self.config {
            if self.revert_refused(shipped, config) {
                return Err(plugin_refused());
            }
            let dir = shipped.user_dir(config);
            if is_link(&dir) {
                remove_link(&dir)?;
            } else {
                for file in [shipped.user_file(config), dir.join(BASE_FILE)] {
                    match std::fs::remove_file(file) {
                        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                        _ => {}
                    }
                }
                // Seulement s'il est vide : ce que l'utilisateur y a ajouté reste.
                let _ = std::fs::remove_dir(dir);
            }
        }
        Ok(SkillText::new(shipped.content.to_string()))
    }
}

/// Un lien, fichier ou dossier, sans suivre sa cible.
fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// Retire un lien sans toucher à sa cible. Sous Windows, un lien de dossier s'enlève comme un
/// dossier.
fn remove_link(link: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        std::fs::remove_dir(link).or_else(|_| std::fs::remove_file(link))
    }
    #[cfg(not(windows))]
    {
        std::fs::remove_file(link)
    }
}

fn shipped(id: &str) -> Result<&'static Shipped> {
    id.strip_prefix("ideuh:")
        .and_then(|name| SHIPPED.iter().find(|s| s.name == name))
        .ok_or_else(|| Error::msg(format!("{id} : ce n'est pas un skill livré avec IDEuh")))
}

/// Version livrée d'un skill d'IDEuh, pour la comparer à celle de l'utilisateur.
pub fn shipped_text(id: &str) -> Result<SkillText> {
    Ok(SkillText::new(shipped(id)?.content.to_string()))
}

fn check_hash(current: &[u8], expected: &str) -> Result<()> {
    if content_hash(current) == expected {
        Ok(())
    } else {
        Err(Error::Stale(
            "le skill a changé depuis sa lecture : rien n'a été écrit".into(),
        ))
    }
}

fn gone() -> Error {
    Error::Stale("le skill a disparu depuis sa lecture : rien n'a été écrit".into())
}

fn unknown(id: &str) -> Error {
    Error::msg(format!("skill inconnu : {id}"))
}

fn plugin_refused() -> Error {
    Error::msg("un skill de plugin n'est pas modifiable")
}

pub async fn list(core: &Core, root: &str) -> Result<Vec<SkillEntry>> {
    let dirs = SkillDirs::of(core, root)?;
    blocking(move || Ok(dirs.list())).await
}

pub async fn read(core: &Core, root: &str, id: String) -> Result<SkillText> {
    let dirs = SkillDirs::of(core, root)?;
    blocking(move || dirs.read(&id)).await
}

pub async fn write(core: &Core, root: &str, id: String, content: String, expected: String) -> Result<SkillText> {
    let dirs = SkillDirs::of(core, root)?;
    blocking(move || dirs.write(&id, &content, &expected)).await
}

pub async fn keep_mine(core: &Core, root: &str, id: String) -> Result<()> {
    let dirs = SkillDirs::of(core, root)?;
    blocking(move || dirs.keep_mine(&id)).await
}

pub async fn revert(core: &Core, root: &str, id: String) -> Result<SkillText> {
    let dirs = SkillDirs::of(core, root)?;
    blocking(move || dirs.revert(&id)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (PathBuf, SkillDirs) {
        let tmp = std::env::temp_dir().join(format!("ideuh-skills-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("projet")).unwrap();
        let tmp = tmp.canonical().unwrap();
        let dirs = SkillDirs {
            claude: Some(tmp.join("claude")),
            config: Some(tmp.join("config")),
            root: tmp.join("projet"),
        };
        (tmp, dirs)
    }

    fn put(path: PathBuf, text: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn entry(dirs: &SkillDirs, id: &str) -> SkillEntry {
        dirs.find(id).unwrap_or_else(|| panic!("{id} absent"))
    }

    const MINE: &str = "---\nname: ideuh\ndescription: La mienne\n---\n";

    #[test]
    fn shipped_skills_have_a_valid_header() {
        for s in SHIPPED {
            assert!(valid_header(s.content), "{}", s.name);
            assert_eq!(frontmatter(s.content).0["name"], s.name);
        }
    }

    #[test]
    fn broken_skills_do_not_hide_the_others() {
        let (tmp, dirs) = setup();
        let user = tmp.join("claude/skills");
        put(user.join("bon/SKILL.md"), b"---\nname: bon\ndescription: Bien\n---\n");
        put(user.join("nu/SKILL.md"), b"# Sans en-tete\n");
        put(user.join("binaire/SKILL.md"), &[0xff, 0xfe, 0x00]);
        std::fs::create_dir_all(user.join("dossier/SKILL.md")).unwrap();
        put(tmp.join("projet/.claude/skills/ideuh/SKILL.md"), MINE.as_bytes());
        assert_eq!(dirs.list().len(), SHIPPED.len() + 5);
        let good = entry(&dirs, "user:bon");
        assert_eq!(good.description, "Bien");
        assert!(good.editable && good.error.is_none());
        let bare = entry(&dirs, "user:nu");
        assert!(bare.error.is_some() && bare.editable);
        for id in ["user:binaire", "user:dossier"] {
            let e = entry(&dirs, id);
            assert!(e.error.is_some() && !e.editable, "{id}");
        }
        assert!(entry(&dirs, "project:ideuh").duplicates_shipped);
        assert!(!entry(&dirs, "ideuh:ideuh").duplicates_shipped);
        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn modified_shipped_skill_is_used_survives_updates_and_reverts() {
        let (tmp, dirs) = setup();
        let config = tmp.join("config");
        let shipped = &SHIPPED[0];
        let original = dirs.read("ideuh:ideuh").unwrap();
        assert_eq!(original.content, shipped.content);
        assert!(!entry(&dirs, "ideuh:ideuh").modified);

        dirs.write("ideuh:ideuh", MINE, &original.hash).unwrap();
        let e = entry(&dirs, "ideuh:ideuh");
        assert!(e.modified && !e.update_available && e.error.is_none());
        let generate = || crate::handoff::ensure_plugin_in(&tmp.join("data"), Some(&config), &dirs.root).unwrap();
        let generated = generate().join("skills/ideuh/SKILL.md");
        assert_eq!(std::fs::read_to_string(&generated).unwrap(), MINE);
        assert_eq!(shipped_text("ideuh:ideuh").unwrap(), original);

        // La version livrée dont part la modification n'est plus celle du programme.
        std::fs::write(config.join("skills/ideuh").join(BASE_FILE), content_hash(b"ancienne")).unwrap();
        assert!(entry(&dirs, "ideuh:ideuh").update_available);
        dirs.keep_mine("ideuh:ideuh").unwrap();
        assert!(!entry(&dirs, "ideuh:ideuh").update_available);
        assert_eq!(dirs.read("ideuh:ideuh").unwrap().content, MINE);
        // Une autre version livrée ensuite : le repère revient.
        std::fs::write(config.join("skills/ideuh").join(BASE_FILE), content_hash(b"ancienne")).unwrap();
        assert!(entry(&dirs, "ideuh:ideuh").update_available);

        // En-tête abîmé : la version livrée est donnée à Claude, le texte reste.
        let mine = dirs.read("ideuh:ideuh").unwrap();
        dirs.write("ideuh:ideuh", "abime", &mine.hash).unwrap();
        let e = entry(&dirs, "ideuh:ideuh");
        assert!(e.error.is_some() && e.update_available, "base conservée");
        generate();
        assert_eq!(std::fs::read_to_string(&generated).unwrap(), shipped.content);
        assert_eq!(dirs.read("ideuh:ideuh").unwrap().content, "abime");

        assert!(dirs.write("ideuh:ideuh", "x", &original.hash).unwrap_err().is_stale());
        assert_eq!(dirs.revert("ideuh:ideuh").unwrap(), original);
        assert!(!entry(&dirs, "ideuh:ideuh").modified);
        assert!(!config.join("skills/ideuh").exists());
        assert!(dirs.keep_mine("ideuh:ideuh").unwrap_err().is_stale());
        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn stale_writes_are_refused() {
        let (tmp, dirs) = setup();
        let file = tmp.join("claude/skills/a/SKILL.md");
        put(file.clone(), b"un");
        let read = dirs.read("user:a").unwrap();
        std::fs::write(&file, "deux").unwrap();
        assert!(dirs.write("user:a", "trois", &read.hash).unwrap_err().is_stale());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "deux");
        let read = dirs.read("user:a").unwrap();
        let written = dirs.write("user:a", "trois", &read.hash).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "trois");
        std::fs::remove_file(&file).unwrap();
        assert!(dirs.write("user:a", "quatre", &written.hash).unwrap_err().is_stale());
        assert!(!file.exists());
        assert!(!dirs.write("../a", "x", &written.hash).unwrap_err().is_stale());
        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn plugin_skills_are_read_only() {
        let (tmp, dirs) = setup();
        let install = tmp.join("claude/plugins/cache/p");
        let file = install.join("skills/s/SKILL.md");
        put(file.clone(), b"---\nname: s\n---\n");
        let installed = serde_json::json!({ "plugins": { "p@m": [{ "installPath": install.slash() }] } });
        put(
            tmp.join("claude/plugins/installed_plugins.json"),
            installed.to_string().as_bytes(),
        );
        let e = entry(&dirs, "plugin:p:s");
        assert_eq!(e.origin, SkillOrigin::Plugin { name: "p".into() });
        assert!(!e.editable);
        let read = dirs.read("plugin:p:s").unwrap();
        assert!(dirs.write("plugin:p:s", "x", &read.hash).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), read.content);
        crate::test_util::remove_dir(tmp);
    }

    #[cfg(unix)]
    #[test]
    fn skills_links_to_an_installed_plugin_are_refused_wherever_it_is() {
        use std::os::unix::fs::symlink;
        let (tmp, dirs) = setup();
        let inside = tmp.join("claude/plugins/cache/p");
        let elsewhere = tmp.join("ailleurs/q");
        for plugin in [&inside, &elsewhere] {
            put(plugin.join("skills/s/SKILL.md"), b"plugin");
        }
        // Installé par un lien : la comparaison porte sur le chemin canonique.
        let linked = tmp.join("lien-vers-q");
        symlink(&elsewhere, &linked).unwrap();
        let installed = serde_json::json!({ "plugins": {
            "p@m": [{ "installPath": inside.slash() }],
            "q@m": [{ "installPath": linked.slash() }],
        }});
        put(
            tmp.join("claude/plugins/installed_plugins.json"),
            installed.to_string().as_bytes(),
        );
        // Désactivé, il reste protégé.
        put(tmp.join("claude/settings.json"), br#"{"enabledPlugins":{"q@m":false}}"#);
        let user = tmp.join("claude/skills");
        std::fs::create_dir_all(&user).unwrap();
        symlink(inside.join("skills/s"), user.join("dedans")).unwrap();
        symlink(elsewhere.join("skills/s"), user.join("dehors")).unwrap();
        let project = tmp.join("projet/.claude/skills/fichier");
        std::fs::create_dir_all(&project).unwrap();
        symlink(elsewhere.join("skills/s/SKILL.md"), project.join("SKILL.md")).unwrap();
        for id in ["user:dedans", "user:dehors", "project:fichier"] {
            assert!(!entry(&dirs, id).editable, "{id}");
            let read = dirs.read(id).unwrap();
            assert!(dirs.write(id, "x", &read.hash).is_err(), "{id}");
        }
        for plugin in [inside, elsewhere] {
            let file = plugin.join("skills/s/SKILL.md");
            assert_eq!(std::fs::read_to_string(file).unwrap(), "plugin");
        }
        crate::test_util::remove_dir(tmp);
    }

    #[cfg(unix)]
    #[test]
    fn a_shipped_skill_linked_to_a_plugin_is_not_written() {
        use std::os::unix::fs::symlink;
        let (tmp, dirs) = setup();
        let install = tmp.join("ailleurs/p");
        let theirs = install.join("skills/s/SKILL.md");
        put(theirs.clone(), MINE.as_bytes());
        let installed = serde_json::json!({ "plugins": { "p@m": [{ "installPath": install.slash() }] } });
        put(
            tmp.join("claude/plugins/installed_plugins.json"),
            installed.to_string().as_bytes(),
        );
        let mine = tmp.join("config/skills/ideuh");
        let refused = |what: &str| {
            assert!(!entry(&dirs, "ideuh:ideuh").editable, "{what}");
            let read = dirs.read("ideuh:ideuh").unwrap();
            assert!(dirs.write("ideuh:ideuh", "x", &read.hash).is_err(), "{what}");
            assert!(dirs.keep_mine("ideuh:ideuh").is_err(), "{what}");
            assert_eq!(std::fs::read_to_string(&theirs).unwrap(), MINE, "{what}");
        };

        // Le fichier, puis le dossier, puis un dossier du plugin encore sans SKILL.md.
        std::fs::create_dir_all(&mine).unwrap();
        symlink(&theirs, mine.join("SKILL.md")).unwrap();
        refused("fichier");
        assert!(!mine.join(BASE_FILE).exists(), "fichier");
        std::fs::remove_dir_all(&mine).unwrap();
        symlink(install.join("skills/s"), &mine).unwrap();
        refused("dossier");
        assert!(!install.join("skills/s").join(BASE_FILE).exists(), "dossier");
        std::fs::remove_file(&mine).unwrap();
        symlink(install.join("skills"), &mine).unwrap();
        refused("dossier vide");
        assert!(!install.join("skills/SKILL.md").exists());
        assert!(!install.join("skills").join(BASE_FILE).exists());

        // Le dossier de l'utilisateur est réel, mais son empreinte mène au plugin.
        std::fs::remove_file(&mine).unwrap();
        put(mine.join("SKILL.md"), MINE.as_bytes());
        symlink(install.join("skills/s").join(BASE_FILE), mine.join(BASE_FILE)).unwrap();
        put(install.join("skills/s").join(BASE_FILE), b"empreinte");
        refused("empreinte");
        assert_eq!(
            std::fs::read(install.join("skills/s").join(BASE_FILE)).unwrap(),
            b"empreinte"
        );
        std::fs::remove_dir_all(&mine).unwrap();

        // Un autre dossier de l'utilisateur reste permis.
        let own = tmp.join("a-moi");
        std::fs::create_dir_all(&own).unwrap();
        symlink(&own, &mine).unwrap();
        assert!(entry(&dirs, "ideuh:ideuh").editable);
        let read = dirs.read("ideuh:ideuh").unwrap();
        dirs.write("ideuh:ideuh", MINE, &read.hash).unwrap();
        assert_eq!(std::fs::read_to_string(own.join("SKILL.md")).unwrap(), MINE);
        crate::test_util::remove_dir(tmp);
    }

    /// `revert` et `keep_mine` ne suppriment ni n'écrivent jamais à travers un lien : la cible
    /// (plugin ou dossier de l'utilisateur) reste intacte.
    #[cfg(unix)]
    #[test]
    fn revert_and_keep_mine_do_not_write_through_a_link() {
        use std::os::unix::fs::symlink;
        // Un plugin installé, et un dossier de l'utilisateur.
        let world = || {
            let (tmp, dirs) = setup();
            let plugin = tmp.join("ailleurs/p/skills/s");
            put(plugin.join("SKILL.md"), b"plugin");
            let installed =
                serde_json::json!({ "plugins": { "p@m": [{ "installPath": tmp.join("ailleurs/p").slash() }] } });
            put(
                tmp.join("claude/plugins/installed_plugins.json"),
                installed.to_string().as_bytes(),
            );
            let home = tmp.join("a-moi");
            put(home.join("SKILL.md"), b"a moi");
            let skill = tmp.join("config/skills/ideuh");
            std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
            (tmp, dirs, plugin, home, skill)
        };

        // Le dossier lié à un plugin : refusé, puis seulement délié.
        let (tmp, dirs, plugin, _, skill) = world();
        symlink(&plugin, &skill).unwrap();
        assert!(dirs.keep_mine("ideuh:ideuh").is_err());
        assert!(!plugin.join(BASE_FILE).exists());
        dirs.revert("ideuh:ideuh").unwrap();
        assert!(!is_link(&skill) && !skill.exists());
        assert_eq!(std::fs::read_to_string(plugin.join("SKILL.md")).unwrap(), "plugin");
        crate::test_util::remove_dir(tmp);

        // Le dossier lié à un dossier de l'utilisateur : gardé, puis délié sans toucher au dossier.
        let (tmp, dirs, _, home, skill) = world();
        symlink(&home, &skill).unwrap();
        dirs.keep_mine("ideuh:ideuh").unwrap();
        assert_eq!(std::fs::read_to_string(home.join("SKILL.md")).unwrap(), "a moi");
        dirs.revert("ideuh:ideuh").unwrap();
        assert!(!is_link(&skill) && !skill.exists());
        assert_eq!(std::fs::read_to_string(home.join("SKILL.md")).unwrap(), "a moi");
        crate::test_util::remove_dir(tmp);

        // Le SKILL.md lié à un plugin : refusé, puis seul le lien est retiré.
        let (tmp, dirs, plugin, _, skill) = world();
        std::fs::create_dir_all(&skill).unwrap();
        symlink(plugin.join("SKILL.md"), skill.join("SKILL.md")).unwrap();
        assert!(dirs.keep_mine("ideuh:ideuh").is_err());
        assert!(!skill.join(BASE_FILE).exists());
        dirs.revert("ideuh:ideuh").unwrap();
        assert!(!is_link(&skill.join("SKILL.md")));
        assert_eq!(std::fs::read_to_string(plugin.join("SKILL.md")).unwrap(), "plugin");
        crate::test_util::remove_dir(tmp);

        // Le SKILL.md lié à un dossier de l'utilisateur : gardé, puis délié.
        let (tmp, dirs, _, home, skill) = world();
        std::fs::create_dir_all(&skill).unwrap();
        symlink(home.join("SKILL.md"), skill.join("SKILL.md")).unwrap();
        dirs.keep_mine("ideuh:ideuh").unwrap();
        assert_eq!(std::fs::read_to_string(home.join("SKILL.md")).unwrap(), "a moi");
        dirs.revert("ideuh:ideuh").unwrap();
        assert!(!is_link(&skill.join("SKILL.md")));
        assert_eq!(std::fs::read_to_string(home.join("SKILL.md")).unwrap(), "a moi");
        crate::test_util::remove_dir(tmp);

        // L'empreinte liée à un plugin : refusé, puis seul le lien est retiré.
        let (tmp, dirs, plugin, _, skill) = world();
        std::fs::create_dir_all(&skill).unwrap();
        put(skill.join("SKILL.md"), MINE.as_bytes());
        put(plugin.join(BASE_FILE), b"empreinte");
        symlink(plugin.join(BASE_FILE), skill.join(BASE_FILE)).unwrap();
        assert!(dirs.keep_mine("ideuh:ideuh").is_err());
        dirs.revert("ideuh:ideuh").unwrap();
        assert!(!is_link(&skill.join(BASE_FILE)));
        assert_eq!(std::fs::read(plugin.join(BASE_FILE)).unwrap(), b"empreinte");
        assert_eq!(std::fs::read_to_string(plugin.join("SKILL.md")).unwrap(), "plugin");
        crate::test_util::remove_dir(tmp);
    }

    /// Un dossier parent lié : refusé vers un plugin, permis vers un dossier de l'utilisateur.
    #[cfg(unix)]
    #[test]
    fn revert_through_a_linked_parent_spares_plugins_only() {
        use std::os::unix::fs::symlink;
        for in_plugin in [true, false] {
            let (tmp, dirs) = setup();
            let installed = serde_json::json!({ "plugins": { "p@m": [{ "installPath": tmp.join("p").slash() }] } });
            put(
                tmp.join("claude/plugins/installed_plugins.json"),
                installed.to_string().as_bytes(),
            );
            let skills = tmp.join(if in_plugin { "p/skills" } else { "a-moi" });
            let file = skills.join("ideuh/SKILL.md");
            put(file.clone(), MINE.as_bytes());
            put(skills.join("ideuh").join(BASE_FILE), b"empreinte");
            std::fs::create_dir_all(tmp.join("config")).unwrap();
            symlink(&skills, tmp.join("config/skills")).unwrap();

            assert_eq!(entry(&dirs, "ideuh:ideuh").revertible, !in_plugin);
            assert_eq!(dirs.revert("ideuh:ideuh").is_ok(), !in_plugin);
            assert_eq!(file.exists(), in_plugin);
            assert_eq!(skills.join("ideuh").join(BASE_FILE).exists(), in_plugin);
            crate::test_util::remove_dir(tmp);
        }
    }

    /// Sous Windows, créer un lien symbolique demande des droits particuliers.
    #[cfg(unix)]
    #[test]
    fn links_stay_inside_the_project_but_are_followed_for_the_user() {
        use std::os::unix::fs::symlink;
        let (tmp, dirs) = setup();
        let outside = tmp.join("dehors");
        put(outside.join("SKILL.md"), b"dehors");
        put(tmp.join("projet/.git/config"), b"git");
        let skills = tmp.join("projet/.claude/skills");
        std::fs::create_dir_all(skills.join("fichier")).unwrap();
        symlink(outside.join("SKILL.md"), skills.join("fichier/SKILL.md")).unwrap();
        symlink(&outside, skills.join("dossier")).unwrap();
        std::fs::create_dir_all(skills.join("depot")).unwrap();
        symlink(tmp.join("projet/.git/config"), skills.join("depot/SKILL.md")).unwrap();
        for id in ["project:fichier", "project:dossier", "project:depot"] {
            assert!(!entry(&dirs, id).editable, "{id}");
            let read = dirs.read(id).unwrap();
            assert!(dirs.write(id, "x", &read.hash).is_err(), "{id}");
        }
        assert_eq!(std::fs::read_to_string(outside.join("SKILL.md")).unwrap(), "dehors");
        assert_eq!(std::fs::read_to_string(tmp.join("projet/.git/config")).unwrap(), "git");

        let user = tmp.join("claude/skills");
        std::fs::create_dir_all(&user).unwrap();
        symlink(&outside, user.join("lien")).unwrap();
        let read = dirs.read("user:lien").unwrap();
        dirs.write("user:lien", "nouveau", &read.hash).unwrap();
        assert!(user.join("lien").is_symlink());
        assert_eq!(std::fs::read_to_string(outside.join("SKILL.md")).unwrap(), "nouveau");
        crate::test_util::remove_dir(tmp);
    }
}
