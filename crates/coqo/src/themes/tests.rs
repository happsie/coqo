// SPDX-License-Identifier: Apache-2.0

//! Theme files: reading, writing, the folder. The Themes page is tested
//! with the Settings tab (`settings::tests`).

use coqo_ui::theme::Theme;
use coqo_ui::{Appearance, Palette, Rgb};

use super::file::{self, GROUPS, ThemeFile};
use super::{Themes, write_file};

#[test]
fn every_token_is_in_one_group() {
    let mut grouped: Vec<&str> = GROUPS.iter().flat_map(|(_, t)| t.iter().copied()).collect();
    grouped.sort_unstable();
    let mut tokens = Palette::TOKENS.to_vec();
    tokens.sort_unstable();
    assert_eq!(grouped, tokens);
}

#[test]
fn a_small_file_takes_the_rest_from_its_base() {
    let parsed = file::parse(
        "name = \"Paper\"\nappearance = \"light\"\nauthor = \"Ana\"\n\
         [colors]\npanel = \"#FAFAFA\"\n[syntax]\nkeyword = \"#123456\"\n\"comment.doc\" = \"#abc\"\n",
    )
    .unwrap();
    assert_eq!(parsed.problems, Vec::<String>::new());
    let theme = parsed.file.theme("paper");
    assert_eq!(theme.id.as_ref(), "paper");
    assert_eq!(theme.name.as_ref(), "Paper");
    assert_eq!(theme.appearance, Appearance::Light);
    assert_eq!(theme.palette.panel, Rgb(0xFAFAFA));
    assert_eq!(theme.palette.text, Palette::LIGHT.text);
    assert_eq!(theme.syntax_color("keyword"), Some(Rgb(0x123456)));
    assert_eq!(theme.syntax_color("comment.doc"), Some(Rgb(0xAABBCC)));
    assert_eq!(parsed.file.author.as_deref(), Some("Ana"));

    // Nothing at all is zen dark, named after its file.
    let empty = file::parse("").unwrap().file.theme("blank");
    assert_eq!(empty.name.as_ref(), "blank");
    assert_eq!(empty.palette, Palette::DARK);
}

#[test]
fn problems_are_reported_and_the_rest_applies() {
    let parsed = file::parse(
        "appearance = \"sepia\"\ncolour = 1\nname = 3\n\
         [colors]\npanle = \"#000000\"\ntext = \"white\"\nblue = \"#0000FF\"\n\
         [syntax]\nkeywrd = \"#111111\"\n",
    )
    .unwrap();
    let mut problems = parsed.problems.clone();
    problems.sort();
    assert_eq!(
        problems,
        [
            "`appearance` should be \"dark\" or \"light\", not \"sepia\"",
            "`colors.panle` is not a colour Coqo knows",
            "`colors.text` should be a colour like \"#1C1D21\", not \"white\"",
            "`colour` is not a theme setting",
            "`name` should be text",
            "`syntax.keywrd` is not a colour Coqo knows",
        ]
    );
    let theme = parsed.file.theme("x");
    assert_eq!(theme.palette.blue, Rgb(0x0000FF));
    assert_eq!(theme.palette.text, Palette::DARK.text);

    let err = file::parse("name = \"oops\n").unwrap_err();
    assert!(err.starts_with("not a theme file: "), "{err}");
}

#[test]
fn a_written_theme_reads_back_the_same() {
    let mut theme = Theme::zen(Appearance::Light);
    theme.palette.sage = Rgb(0x0A0B0C);
    theme.syntax.insert("string.escape".into(), Rgb(0x445566));
    let mut out = ThemeFile::from_theme(&theme, "Mine \"quoted\"");
    out.author = Some("Ana".into());
    out.source = Some("https://example.com/mine.toml".into());
    let text = out.to_toml();
    assert!(text.contains("# Surfaces\nground = "), "{text}");
    assert!(text.contains("sage = \"#0A0B0C\""), "{text}");
    let back = file::parse(&text).unwrap();
    assert_eq!(back.problems, Vec::<String>::new());
    assert_eq!(back.file, out);
    let read = back.file.theme("mine");
    assert_eq!(read.palette, theme.palette);
    assert_eq!(read.syntax, theme.syntax);
}

#[test]
fn slugs_are_file_names() {
    assert_eq!(file::slug("Nord-ish Night!"), "nord-ish-night");
    assert_eq!(file::slug("  Zen dark copy "), "zen-dark-copy");
    assert_eq!(file::slug("✨"), "theme");
}

#[test]
fn the_folder_lists_themes_and_reports_broken_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = |n: &str| dir.path().join(n);
    write_file(&path("b.toml"), "name = \"Beta\"\n").unwrap();
    write_file(
        &path("a.toml"),
        "name = \"alpha\"\n[colors]\nnope = \"#000000\"\n",
    )
    .unwrap();
    write_file(&path("broken.toml"), "name = \n").unwrap();
    write_file(&path("dark.toml"), "").unwrap();
    std::fs::write(path("notes.txt"), "not a theme").unwrap();

    let themes = Themes::scan(dir.path());
    let ids: Vec<_> = themes
        .all()
        .iter()
        .map(|e| e.theme.id.to_string())
        .collect();
    assert_eq!(ids, ["dark", "light", "a", "b"]);
    assert_eq!(themes.find("a").unwrap().problems.len(), 1);
    assert!(themes.find("dark").unwrap().is_shipped());
    assert!(themes.find("system").is_none());
    assert!(themes.find("zzz").is_none());
    let broken: Vec<_> = themes.broken().iter().map(|b| b.file.as_str()).collect();
    assert_eq!(broken, ["broken.toml", "dark.toml"]);

    assert_eq!(themes.free_id("c"), "c");
    assert_eq!(themes.free_id("a"), "a-2");
    assert_eq!(themes.free_id("light"), "light-2");
    // No partial file is left behind.
    assert!(!path(".b.toml.partial").exists());

    // The folder's stamp sees a change; a missing folder is empty.
    assert_eq!(Themes::scan(dir.path()), themes);
    write_file(&path("b.toml"), "name = \"Beta two\"\n").unwrap();
    assert_ne!(Themes::scan(dir.path()), themes);
    assert_eq!(Themes::scan(&path("missing")).all().len(), 2);
}

#[test]
fn a_key_is_written_keeping_the_file_s_comments() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.toml");
    write_file(
        &path,
        "# mine\nname = \"T\"\n\n[colors]\n# warm\npanel = \"#111111\" # night\n",
    )
    .unwrap();
    file::write_key(&path, Some("colors"), "panel", Some("#222222")).unwrap();
    file::write_key(&path, Some("syntax"), "comment.doc", Some("#333333")).unwrap();
    file::write_key(&path, None, "name", Some("Two")).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.starts_with("# mine\nname = \"Two\"\n"), "{text}");
    assert!(
        text.contains("# warm\npanel = \"#222222\" # night\n"),
        "{text}"
    );
    let parsed = file::parse(&text).unwrap();
    assert_eq!(parsed.problems, Vec::<String>::new());
    assert_eq!(parsed.file.syntax.get("comment.doc"), Some(&Rgb(0x333333)));
    file::write_key(&path, Some("colors"), "panel", None).unwrap();
    let parsed = file::read(&path).unwrap();
    assert!(parsed.file.colors.is_empty());
    assert!(file::write_key(&dir.path().join("missing.toml"), None, "name", Some("x")).is_err());
}

#[test]
fn the_editor_lists_every_token_and_warns_on_weak_text() {
    use super::editor::{groups, weak_contrast};
    let listed: Vec<String> = groups()
        .into_iter()
        .flat_map(|(_, f)| f)
        .filter(|f| f.table == "colors")
        .map(|f| f.key.to_owned())
        .collect();
    assert_eq!(listed.len(), Palette::TOKENS.len());
    let classes = coqo_ui::theme::syntax_classes();
    assert!(file::EDITOR_SYNTAX.iter().all(|c| classes.contains(c)));
    assert!(
        Palette::TOKENS
            .iter()
            .chain(file::EDITOR_SYNTAX)
            .all(|k| !file::purpose(k).is_empty())
    );

    let mut theme = Theme::zen(Appearance::Dark);
    assert_eq!(weak_contrast(&theme, "text_subtle"), None);
    theme.palette.text_subtle = Rgb(0x3A3B42);
    let (ratio, bg) = weak_contrast(&theme, "text_subtle").unwrap();
    assert!(ratio < 4.5);
    assert_eq!(bg, "surface_selected");
    // Backgrounds aren't text.
    assert_eq!(weak_contrast(&theme, "panel"), None);

    assert_eq!(file::parse_full("#2e3440"), Some(Rgb(0x2E3440)));
    assert_eq!(file::parse_full("2E3440"), Some(Rgb(0x2E3440)));
    assert_eq!(file::parse_full("#2E3"), None);
}

#[test]
fn links_become_raw_files() {
    use super::install::raw_url;
    assert_eq!(
        raw_url(" https://github.com/ana/themes/blob/main/dark/nord.toml?plain=1#L3 ").unwrap(),
        "https://raw.githubusercontent.com/ana/themes/main/dark/nord.toml"
    );
    assert_eq!(
        raw_url("https://github.com/ana/themes/raw/v1/nord.toml").unwrap(),
        "https://raw.githubusercontent.com/ana/themes/v1/nord.toml"
    );
    assert_eq!(
        raw_url("https://gist.github.com/ana/0123abcd#file-nord-toml").unwrap(),
        "https://gist.github.com/ana/0123abcd/raw"
    );
    assert_eq!(
        raw_url("https://gist.github.com/ana/0123abcd/raw/nord.toml").unwrap(),
        "https://gist.github.com/ana/0123abcd/raw/nord.toml"
    );
    assert_eq!(
        raw_url("https://raw.githubusercontent.com/ana/themes/main/nord.toml").unwrap(),
        "https://raw.githubusercontent.com/ana/themes/main/nord.toml"
    );
    assert_eq!(
        raw_url("https://example.com/t/nord.toml?v=2").unwrap(),
        "https://example.com/t/nord.toml?v=2"
    );
    assert!(
        raw_url("http://example.com/nord.toml")
            .unwrap_err()
            .contains("https")
    );
    assert!(
        raw_url("https://github.com/ana/themes")
            .unwrap_err()
            .contains("file itself")
    );
    assert!(raw_url("nord.toml").is_err());
    assert!(raw_url("https://").is_err());
}

#[test]
fn an_installed_theme_remembers_its_link_and_updates_in_place() {
    use super::install::{accept, save};
    let dir = tempfile::tempdir().unwrap();
    let link = "https://github.com/ana/themes/blob/main/nord.toml";
    let text = "# Nord, by Ana\nname = \"Nord-ish\"\n[colors]\npanel = \"#2E3440\"\n";

    assert!(
        accept("[package]\nname2 = 1\n")
            .unwrap_err()
            .contains("no name")
    );
    assert!(
        accept("not = = toml")
            .unwrap_err()
            .contains("isn't a Coqo theme")
    );

    let themes = Themes::scan(dir.path());
    let id = save(&themes, link, text, None).unwrap();
    assert_eq!(id, "nord-ish");
    let themes = Themes::scan(dir.path());
    let entry = themes.find("nord-ish").unwrap();
    assert_eq!(entry.source.as_deref(), Some(link));
    assert_eq!(entry.theme.palette.panel, Rgb(0x2E3440));
    let written = std::fs::read_to_string(themes.path_of("nord-ish")).unwrap();
    assert!(written.starts_with("# Nord, by Ana\n"), "{written}");

    // The same link again updates it; another link gets a file of its own.
    let newer = text.replace("#2E3440", "#3B4252");
    assert_eq!(save(&themes, link, &newer, None).unwrap(), "nord-ish");
    let other = save(&themes, "https://example.com/x/nord.toml", text, None).unwrap();
    assert_eq!(other, "nord-ish-2");
    let themes = Themes::scan(dir.path());
    assert_eq!(
        themes.find("nord-ish").unwrap().theme.palette.panel,
        Rgb(0x3B4252)
    );
    // A file with no name is named after the link.
    let id = save(
        &themes,
        "https://example.com/paper.toml",
        "[colors]\nsage = \"#000000\"\n",
        None,
    )
    .unwrap();
    assert_eq!(id, "paper");
}

#[test]
fn the_poller_picks_up_a_changed_theme_file() {
    let cx = coqo_ui::test::TestAppContext::single();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.toml");
    write_file(&path, "name = \"One\"\n").unwrap();
    let folder = dir.path().to_owned();
    cx.update(|cx| super::init_at(folder, cx));
    assert_eq!(
        cx.update(|cx| super::get(cx).find("p").unwrap().theme.name.to_string()),
        "One"
    );

    write_file(&path, "name = \"Two, longer\"\n").unwrap();
    cx.executor().advance_clock(super::POLL);
    cx.executor().allow_parking();
    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| super::get(cx).find("p").unwrap().theme.name.to_string()),
        "Two, longer"
    );
}
