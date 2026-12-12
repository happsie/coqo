// SPDX-License-Identifier: Apache-2.0

//! The change map's PHP rules (#1261): a call with no receiver is a
//! function, a variable is never a caller, `use` imports resolve by
//! namespace, `$this->m()` and `parent::m()` follow `extends` and traits,
//! top-level code has its file as caller, and `vendor/` is never a target.

use std::collections::HashMap;
use std::sync::Arc;

use coqo_symbols::changemap::{Direction, MapLimits, neighbours};
use coqo_symbols::nav::IndexFiles;
use coqo_symbols::{FileKey, FileSymbols, Pos, Stamp, SymbolIndex, indexed_language};
use coqo_syntax::SymbolKind;

/// `from -> to Confidence` for each link of the callers or callees of the
/// method or function `word` defined in `path` (`function word`).
fn layer(files: &[(&str, &str)], path: &str, word: &str, direction: Direction) -> Vec<String> {
    let mut index = SymbolIndex::new();
    let mut texts = HashMap::new();
    for (p, text) in files {
        let key = FileKey::new(0, *p);
        let lang = indexed_language(p).unwrap();
        index.insert(
            key.clone(),
            Stamp::default(),
            Arc::new(FileSymbols::extract(lang, text)),
        );
        texts.insert(key, (*text).to_owned());
    }
    let snapshot = index.snapshot();
    let listing = index.listing();
    let key = FileKey::new(0, path);
    let text = texts[&key].clone();
    let (line, col) = text
        .lines()
        .enumerate()
        .find_map(|(i, l)| {
            l.find(&format!("function {word}("))
                .map(|c| (i, c + "function ".len()))
        })
        .unwrap();
    let read = |k: &FileKey| texts.get(k).cloned();
    let m = neighbours(
        &key,
        text.clone(),
        Pos::new(line as u32, col as u32),
        direction,
        &listing,
        &read,
        IndexFiles {
            snapshot: &snapshot,
            overlay: &[],
        },
        MapLimits::default(),
    );
    assert_eq!(
        m.nodes.first().map(|n| n.name.as_str()),
        Some(word),
        "{m:#?}"
    );
    let mut out: Vec<String> = m
        .edges
        .iter()
        .map(|e| {
            let (from, to) = (&m.nodes[e.from], &m.nodes[e.to]);
            let kind = |k: SymbolKind| {
                if k == SymbolKind::Module {
                    " (file)"
                } else {
                    ""
                }
            };
            format!(
                "{}{} -> {}{} {:?}",
                from.name,
                kind(from.kind),
                to.name,
                kind(to.kind),
                e.confidence
            )
        })
        .collect();
    out.sort();
    out
}

const DATE_HELPER: &str = "<?php
namespace Kanboard\\Helper;

class DateHelper
{
    public function time($value)
    {
        return date('H:i', $value);
    }

    public function date($value)
    {
        return $value;
    }

    public function age($value)
    {
        $now = time();
        $when = date('Y', $value);
        return reset($value) . format_age($now - $value) . $this->date($when);
    }
}
";

const FUNCTIONS: &str = "<?php

function format_age($seconds)
{
    return $seconds;
}
";

const CA_BUNDLE: &str = "<?php
namespace Composer\\CaBundle;

class CaBundle
{
    public static function reset()
    {
    }
}
";

#[test]
fn a_bare_call_is_a_function_never_a_same_file_method() {
    let files = [
        ("app/Helper/DateHelper.php", DATE_HELPER),
        ("app/functions.php", FUNCTIONS),
        ("vendor/composer/ca-bundle/src/CaBundle.php", CA_BUNDLE),
    ];
    // `time()`, `date()` and `reset()` are PHP's; `format_age()` is the
    // workspace's global function, and `$this->date()` is the method.
    assert_eq!(
        layer(
            &files,
            "app/Helper/DateHelper.php",
            "age",
            Direction::Callees
        ),
        ["age -> date Certain", "age -> format_age Certain"]
    );
    let date_callers = layer(
        &files,
        "app/Helper/DateHelper.php",
        "date",
        Direction::Callers,
    );
    // `time` calls PHP's `date()`, not the method.
    assert_eq!(date_callers, ["age -> date Certain"]);
}

const OPTIONS: &str = "<?php
namespace YOURLS\\Database;

class Options
{
    public function update($name, $value)
    {
        return true;
    }
}
";

const OPTION_FUNCTIONS: &str = "<?php

function yourls_update_clicks($keyword, $clicks)
{
    if ($clicks) {
        $update = 'UPDATE `t` SET clicks = :clicks';
    } else {
        $update = 'UPDATE `t` SET clicks = clicks + 1';
    }
    // Try and update the click count.
    try {
        return run($update);
    } catch (Exception $e) {
    }
}

function yourls_update_option($name, $value)
{
    $option = new \\YOURLS\\Database\\Options();
    $update = $option->update($name, $value);
    return $update;
}
";

#[test]
fn a_variable_is_never_a_caller() {
    let files = [
        ("includes/Database/Options.php", OPTIONS),
        ("includes/functions.php", OPTION_FUNCTIONS),
    ];
    // `$update` holds a query or a result; only `->update(` calls.
    assert_eq!(
        layer(
            &files,
            "includes/Database/Options.php",
            "update",
            Direction::Callers
        ),
        ["yourls_update_option -> update Likely"]
    );
}

const BOOKSTACK_REQUEST: &str = "<?php
namespace BookStack\\Http;

class Request
{
    public function input($key)
    {
        return $key;
    }
}
";

const CONTROLLER_LARAVEL: &str = "<?php
namespace BookStack\\Users\\Controllers;

use Illuminate\\Http\\Request;

class UserController
{
    public function store(Request $request)
    {
        return new Request();
    }
}
";

const CONTROLLER_OWN: &str = "<?php
namespace BookStack\\Users\\Controllers;

use BookStack\\Http\\Request;

class ProfileController
{
    public function store(Request $request)
    {
        return new Request();
    }
}
";

#[test]
fn a_use_import_resolves_by_namespace() {
    let files = [
        ("app/Http/Request.php", BOOKSTACK_REQUEST),
        (
            "app/Users/Controllers/UserController.php",
            CONTROLLER_LARAVEL,
        ),
        (
            "app/Users/Controllers/ProfileController.php",
            CONTROLLER_OWN,
        ),
    ];
    // `Illuminate\Http\Request` is Laravel's, not `BookStack\Http\Request`.
    assert!(
        layer(
            &files,
            "app/Users/Controllers/UserController.php",
            "store",
            Direction::Callees
        )
        .is_empty()
    );
    assert_eq!(
        layer(
            &files,
            "app/Users/Controllers/ProfileController.php",
            "store",
            Direction::Callees
        ),
        ["store -> Request Certain"]
    );
}

const BASE_CONTROLLER: &str = "<?php
namespace BookStack\\Http;

abstract class Controller
{
    protected function checkPermission($permission)
    {
    }

    protected function boot()
    {
    }
}
";

const LOGS: &str = "<?php
namespace BookStack\\Activity;

trait LogsActivity
{
    protected function logActivity($type)
    {
    }
}
";

const PAGE_CONTROLLER: &str = "<?php
namespace BookStack\\Entities\\Controllers;

use BookStack\\Activity\\LogsActivity;
use BookStack\\Http\\Controller;

class PageController extends Controller
{
    use LogsActivity;

    protected function boot()
    {
        parent::boot();
    }

    public function update($id)
    {
        $this->checkPermission('page-update');
        $this->logActivity('page_update');
    }
}
";

#[test]
fn inherited_methods_and_parent_calls_follow_extends_and_traits() {
    let files = [
        ("app/Http/Controller.php", BASE_CONTROLLER),
        ("app/Activity/LogsActivity.php", LOGS),
        (
            "app/Entities/Controllers/PageController.php",
            PAGE_CONTROLLER,
        ),
    ];
    let page = "app/Entities/Controllers/PageController.php";
    assert_eq!(
        layer(&files, page, "update", Direction::Callees),
        [
            "update -> checkPermission Certain",
            "update -> logActivity Certain"
        ]
    );
    // `parent::boot()` is the parent's, not the method it is called from.
    assert_eq!(
        layer(&files, page, "boot", Direction::Callees),
        ["boot -> boot Certain"]
    );
    assert_eq!(
        layer(
            &files,
            "app/Http/Controller.php",
            "checkPermission",
            Direction::Callers
        ),
        ["update -> checkPermission Certain"]
    );
    assert_eq!(
        layer(
            &files,
            "app/Http/Controller.php",
            "boot",
            Direction::Callers
        ),
        ["boot -> boot Certain"]
    );
}

const YOURLS_FUNCTIONS: &str = "<?php

function yourls_redirect($location, $code = 301)
{
    return $location;
}
";

const YOURLS_INDEX: &str = "<?php
require_once __DIR__ . '/includes/load-yourls.php';

if (!isset($_GET['u'])) {
    yourls_redirect('admin/', 302);
}
?>
<html><body><?php yourls_redirect('x'); ?></body></html>
";

#[test]
fn a_call_at_the_top_level_has_its_file_as_caller() {
    let files = [
        ("includes/functions.php", YOURLS_FUNCTIONS),
        ("yourls-go.php", YOURLS_INDEX),
    ];
    assert_eq!(
        layer(
            &files,
            "includes/functions.php",
            "yourls_redirect",
            Direction::Callers
        ),
        ["yourls-go.php (file) -> yourls_redirect Certain"]
    );
}

const VENDOR_USE: &str = "<?php
namespace YOURLS\\Http;

use Composer\\CaBundle\\CaBundle;

class Client
{
    public function options()
    {
        return CaBundle::reset();
    }
}
";

#[test]
fn vendored_code_is_never_a_link_target() {
    let files = [
        ("vendor/composer/ca-bundle/src/CaBundle.php", CA_BUNDLE),
        ("includes/Http/Client.php", VENDOR_USE),
    ];
    assert!(
        layer(
            &files,
            "includes/Http/Client.php",
            "options",
            Direction::Callees
        )
        .is_empty()
    );
}
