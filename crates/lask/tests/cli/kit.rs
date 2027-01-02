//! Dependencies in git repositories of this machine, for the tests of what
//! lask does with them: a project that depends on `kit`, which depends on
//! `leaf`.

use crate::harness::*;

/// A directory, the repositories in it, and the project that depends on
/// them.
pub struct Kit {
    pub root: Folder,
    pub project: Folder,
}

/// A repository in this directory with one commit, tagged `v1`. Gives its
/// URL.
pub fn repository(root: &Folder, name: &str, files: &[(&str, &str)]) -> String {
    let repository = root.at(name);
    repository.write_all(files);
    repository.git("init --quiet");
    repository.git("add .");
    repository.git(["commit", "--quiet", "-m", name]);
    repository.git("tag v1");
    format!("file://{}", repository.path())
}

/// A `lask.json` of one dependency on a repository.
pub fn depending(name: &str, url: &str, rev: &str) -> String {
    format!(r#"{{"dependencies": {{"{name}": {{"git": "{url}", "rev": "{rev}"}}}}}}"#)
}

impl Kit {
    pub fn new() -> Kit {
        let root = folder();
        let leaf = [("main.lask", "leafy(): String = \"leaf\"\n")];
        let leaf = repository(&root, "leaf", &leaf);
        let kit = [
            (
                "main.lask",
                "import { leafy } from \"leaf\"\nhello(): String = leafy()\n",
            ),
            ("lask.json", &depending("leaf", &leaf, "v1")),
        ];
        let kit = repository(&root, "kit", &kit);
        let project = root.at("proj");
        project.write(
            "main.lask",
            "import { hello } from \"kit\"\nf(): String = hello()\n",
        );
        let added = project.lask(["deps", "add", "kit", "--git", &kit, "--rev", "v1"]);
        assert_eq!(added.code, 0, "{}", added.err);
        Kit { root, project }
    }

    pub fn lask(&self, args: impl Words) -> Ran {
        self.project.lask(args)
    }

    pub fn url(&self) -> String {
        format!("file://{}/kit", self.root.path())
    }

    /// Gives `kit` a second release, and has the project ask for it.
    pub fn bump(&self) {
        self.root.at("kit").git("tag v2");
        let asked = self.project.read("lask.json");
        self.project
            .write("lask.json", asked.replace("\"v1\"", "\"v2\""));
    }

    /// With no module that imports `kit`.
    pub fn unused(&self) {
        self.project.write("main.lask", "f(): String = \"x\"\n");
    }

    /// Takes the repositories away.
    pub fn offline(&self) {
        self.root.remove("kit");
        self.root.remove("leaf");
    }

    pub fn drop_cache(&self) {
        self.project.remove(".lask/deps");
    }

    /// The line of `deps list` of a dependency.
    pub fn row(&self, name: &str) -> String {
        let listed = self.lask("deps list");
        assert_eq!(listed.code, 0, "{}", listed.err);
        let row = (listed.out.lines()).find(|line| line.starts_with(&format!("{name} ")));
        row.unwrap_or("").into()
    }
}

/// What a directory has in it, and nothing if it is not there.
pub fn entries(dir: &Folder, path: &str) -> Vec<String> {
    if dir.has(path) {
        lask_testing::files::names_in(dir.join(path).as_ref())
    } else {
        vec![]
    }
}
