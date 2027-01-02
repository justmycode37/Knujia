//! The languages, as one table. A row says what the grammar of a language calls the things that
//! Knujia knows. Everything else works the same for all of them.

use crate::Kind;
use std::num::NonZeroU16;
use std::sync::OnceLock;
use tree_sitter_language::LanguageFn;

/// Static per-`kind_id` classification flags used by `is_whole`, `colours`, and `read`.
pub(crate) const WHOLE_ALWAYS: u16 = 1 << 0;
pub(crate) const WHOLE_STRING: u16 = 1 << 1;
pub(crate) const ESCAPE_SEQ: u16 = 1 << 2;
pub(crate) const COMMENT: u16 = 1 << 3;
pub(crate) const SKIP: u16 = 1 << 4;
pub(crate) const VALUE_ANY: u16 = 1 << 5;
pub(crate) const NUMBER: u16 = 1 << 6;
pub(crate) const WORD: u16 = 1 << 7;
pub(crate) const ITEM: u16 = 1 << 8;
pub(crate) const USED_LEAF: u16 = 1 << 9;
pub(crate) const WORD_LEAF: u16 = 1 << 10;
pub(crate) const COMMAND_NAME: u16 = 1 << 11;
pub(crate) const PARAM: u16 = 1 << 12;
pub(crate) const PARAM_NON_TYPE: u16 = 1 << 13;
pub(crate) const DECLARATOR: u16 = 1 << 14;

/// What a node of the syntax tree is to Knujia.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Role {
    Other,
    /// Has a name and is worth talking about.
    Item(Kind),
    /// Goes around an item and belongs to it, such as `export` or a decorated function.
    Wrap,
    /// Holds items without being one itself: a namespace, an `#ifdef`.
    Space,
    /// Holds the members of a type.
    Members,
    /// Its elements can be added independently of each other: an array, a dictionary, names of an import.
    List,
    /// One case of a `match`. Only for languages where cases don't fall through.
    Case,
    Import,
    Comment,
    /// Belongs to the item that follows: `#[test]`.
    Attribute,
}

/// How a language says that something can be used from elsewhere.
#[derive(Clone, Copy)]
pub enum Public {
    With(&'static str),
    Without(&'static [&'static str]),
    Capital,
    NoUnderscore,
}

struct Row {
    /// File endings, or whole file names.
    files: &'static str,
    grammar: LanguageFn,
    functions: &'static str,
    types: &'static str,
    values: &'static str,
    sections: &'static str,
    wraps: &'static str,
    spaces: &'static str,
    members: &'static str,
    lists: &'static str,
    cases: &'static str,
    imports: &'static str,
    public: Public,
    /// How deep the outline goes.
    depth: usize,
}

const NONE: Row = Row {
    files: "", grammar: tree_sitter_json::LANGUAGE, functions: "", types: "", values: "", sections: "", wraps: "", spaces: "",
    members: "", lists: "", cases: "", imports: "", public: Public::Without(&["private", "fileprivate"]), depth: usize::MAX,
};

const JAVASCRIPT: Row = Row {
    files: "js mjs cjs jsx",
    grammar: tree_sitter_javascript::LANGUAGE,
    functions: "function_declaration generator_function_declaration method_definition",
    types: "class_declaration",
    values: "variable_declarator field_definition assignment_expression",
    wraps: "export_statement lexical_declaration variable_declaration expression_statement",
    members: "class_body",
    lists: "named_imports export_clause object array",
    imports: "import_statement",
    public: Public::With("export"),
    ..NONE
};

const TYPESCRIPT: Row = Row {
    files: "ts mts cts",
    grammar: tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
    functions: "function_declaration generator_function_declaration function_signature method_definition method_signature abstract_method_signature",
    types: "class_declaration abstract_class_declaration interface_declaration enum_declaration type_alias_declaration internal_module module",
    values: "variable_declarator public_field_definition property_signature enum_assignment property_identifier assignment_expression",
    wraps: "export_statement lexical_declaration variable_declaration expression_statement ambient_declaration",
    members: "class_body interface_body object_type enum_body",
    ..JAVASCRIPT
};

const C: Row = Row {
    files: "c h",
    grammar: tree_sitter_c::LANGUAGE,
    functions: "function_definition preproc_function_def",
    types: "struct_specifier union_specifier enum_specifier type_definition",
    values: "declaration field_declaration enumerator preproc_def",
    spaces: "linkage_specification preproc_ifdef preproc_if preproc_else preproc_elif declaration_list",
    members: "field_declaration_list enumerator_list",
    lists: "initializer_list",
    imports: "preproc_include",
    public: Public::Without(&["static"]),
    ..NONE
};

const ROWS: &[Row] = &[
    Row {
        files: "rs",
        grammar: tree_sitter_rust::LANGUAGE,
        functions: "function_item function_signature_item macro_definition",
        types: "struct_item enum_item union_item trait_item impl_item mod_item type_item associated_type",
        values: "const_item static_item field_declaration enum_variant",
        spaces: "foreign_mod_item",
        members: "declaration_list field_declaration_list enum_variant_list",
        lists: "use_list array_expression field_initializer_list",
        cases: "match_arm",
        imports: "use_declaration",
        public: Public::With("pub"),
        ..NONE
    },
    TYPESCRIPT,
    Row { files: "tsx", grammar: tree_sitter_typescript::LANGUAGE_TSX, ..TYPESCRIPT },
    JAVASCRIPT,
    Row {
        files: "py pyi",
        grammar: tree_sitter_python::LANGUAGE,
        functions: "function_definition",
        types: "class_definition type_alias_statement",
        values: "assignment",
        wraps: "decorated_definition expression_statement",
        lists: "list dictionary set import_from_statement",
        cases: "case_clause",
        imports: "import_statement import_from_statement future_import_statement",
        public: Public::NoUnderscore,
        ..NONE
    },
    Row {
        files: "go",
        grammar: tree_sitter_go::LANGUAGE,
        functions: "function_declaration method_declaration method_elem",
        types: "type_spec type_alias",
        values: "const_spec var_spec field_declaration",
        wraps: "type_declaration const_declaration var_declaration var_spec_list",
        members: "field_declaration_list interface_type",
        lists: "import_spec_list literal_value",
        cases: "expression_case type_case",
        imports: "import_declaration",
        public: Public::Capital,
        ..NONE
    },
    Row {
        files: "java",
        grammar: tree_sitter_java::LANGUAGE,
        functions: "method_declaration constructor_declaration compact_constructor_declaration",
        types: "class_declaration interface_declaration enum_declaration record_declaration annotation_type_declaration",
        values: "field_declaration enum_constant constant_declaration",
        spaces: "enum_body_declarations",
        members: "class_body interface_body enum_body annotation_type_body",
        lists: "array_initializer",
        cases: "switch_rule",
        imports: "import_declaration",
        ..NONE
    },
    C,
    Row {
        files: "cpp cc cxx hpp hh hxx ino",
        grammar: tree_sitter_cpp::LANGUAGE,
        types: "struct_specifier union_specifier enum_specifier type_definition class_specifier alias_declaration concept_definition",
        wraps: "template_declaration",
        spaces: "linkage_specification preproc_ifdef preproc_if preproc_else preproc_elif declaration_list namespace_definition",
        ..C
    },
    Row {
        files: "cs",
        grammar: tree_sitter_c_sharp::LANGUAGE,
        functions: "method_declaration constructor_declaration destructor_declaration delegate_declaration",
        types: "class_declaration struct_declaration interface_declaration record_declaration enum_declaration",
        values: "field_declaration property_declaration event_field_declaration event_declaration enum_member_declaration",
        spaces: "namespace_declaration",
        members: "declaration_list enum_member_declaration_list",
        lists: "initializer_expression",
        cases: "switch_expression_arm",
        imports: "using_directive",
        ..NONE
    },
    Row {
        files: "rb rake gemspec rakefile gemfile",
        grammar: tree_sitter_ruby::LANGUAGE,
        functions: "method singleton_method",
        types: "class module",
        values: "assignment",
        lists: "array hash",
        imports: "call",
        ..NONE
    },
    Row {
        files: "php",
        grammar: tree_sitter_php::LANGUAGE_PHP,
        functions: "function_definition method_declaration",
        types: "class_declaration interface_declaration trait_declaration enum_declaration",
        values: "const_declaration property_declaration enum_case",
        members: "declaration_list enum_declaration_list",
        lists: "array_creation_expression namespace_use_group",
        cases: "match_conditional_expression",
        imports: "namespace_use_declaration",
        ..NONE
    },
    Row {
        files: "swift",
        grammar: tree_sitter_swift::LANGUAGE,
        functions: "function_declaration init_declaration deinit_declaration protocol_function_declaration subscript_declaration",
        types: "class_declaration protocol_declaration typealias_declaration associatedtype_declaration",
        values: "property_declaration protocol_property_declaration enum_entry",
        members: "class_body enum_class_body protocol_body",
        lists: "array_literal dictionary_literal",
        cases: "switch_entry",
        imports: "import_declaration",
        ..NONE
    },
    Row {
        files: "kt kts",
        grammar: tree_sitter_kotlin_ng::LANGUAGE,
        functions: "function_declaration secondary_constructor",
        types: "class_declaration object_declaration companion_object type_alias",
        values: "property_declaration enum_entry",
        members: "class_body enum_class_body",
        lists: "collection_literal",
        cases: "when_entry",
        imports: "import",
        ..NONE
    },
    Row {
        files: "sh bash zsh bashrc zshrc",
        grammar: tree_sitter_bash::LANGUAGE,
        functions: "function_definition",
        values: "variable_assignment",
        wraps: "declaration_command",
        lists: "array",
        ..NONE
    },
    Row {
        files: "json jsonc webmanifest",
        grammar: tree_sitter_json::LANGUAGE,
        sections: "pair",
        members: "object",
        lists: "array",
        depth: 2,
        ..NONE
    },
    Row {
        files: "toml cargo.lock poetry.lock uv.lock",
        grammar: tree_sitter_toml_ng::LANGUAGE,
        sections: "table table_array_element pair",
        members: "inline_table",
        lists: "array",
        depth: 2,
        ..NONE
    },
    Row {
        files: "yaml yml",
        grammar: tree_sitter_yaml::LANGUAGE,
        sections: "block_mapping_pair flow_pair",
        spaces: "document block_node",
        members: "block_mapping flow_mapping",
        lists: "block_sequence flow_sequence",
        depth: 2,
        ..NONE
    },
    Row {
        files: "css scss",
        grammar: tree_sitter_css::LANGUAGE,
        sections: "rule_set media_statement keyframes_statement supports_statement at_rule keyframe_block declaration",
        members: "block keyframe_block_list",
        imports: "import_statement",
        depth: 1,
        ..NONE
    },
];

/// A row that is ready to use.
pub struct Language {
    pub grammar: tree_sitter::Language,
    pub depth: usize,
    /// Macros can stand for anything, so an error may be none.
    pub preprocessed: bool,
    pub public: Public,
    /// By the number of a kind of node; unnamed kinds are `Role::Other`.
    roles: Vec<Role>,
    /// Static bitflags per `kind_id` (`WHOLE_*`, `COMMENT`, `USED_LEAF`, ...).
    kind_flags: Vec<u16>,
    /// Whether this grammar defines an `escape_sequence` kind at all.
    has_escape_seq: bool,
    /// Precomputed field IDs to avoid per-node C string lookups.
    pub(crate) f_name: Option<NonZeroU16>,
    pub(crate) f_declarator: Option<NonZeroU16>,
    pub(crate) f_pattern: Option<NonZeroU16>,
    pub(crate) f_left: Option<NonZeroU16>,
    pub(crate) f_type: Option<NonZeroU16>,
    pub(crate) f_value: Option<NonZeroU16>,
    pub(crate) f_default_value: Option<NonZeroU16>,
}

impl Language {
    #[inline]
    pub(crate) fn flags(&self, kind_id: u16) -> u16 {
        self.kind_flags.get(kind_id as usize).copied().unwrap_or(0)
    }

    #[inline]
    pub fn role(&self, node: tree_sitter::Node) -> Role {
        self.roles.get(node.kind_id() as usize).copied().unwrap_or(Role::Other)
    }

    /// Whether a `string` node (already known to have `WHOLE_STRING`) has no named children other
    /// than `escape_sequence`, avoiding `node.walk()` allocation on the common cases.
    #[inline]
    pub(crate) fn is_whole_string(&self, node: tree_sitter::Node) -> bool {
        let count = node.named_child_count();
        if count == 0 {
            return true;
        }
        if !self.has_escape_seq {
            return false;
        }
        let is_esc = |kid: tree_sitter::Node| (self.flags(kid.kind_id()) & ESCAPE_SEQ) != 0;
        if count <= 4 {
            (0..count as u32).all(|i| node.named_child(i).is_some_and(is_esc))
        } else {
            node.named_child(0).is_some_and(is_esc) && node.named_children(&mut node.walk()).skip(1).all(is_esc)
        }
    }

    /// Some grammars have only the quotes of a string as its children, so what is in it would be missed.
    #[inline]
    pub fn is_whole(&self, node: tree_sitter::Node) -> bool {
        let flags = self.flags(node.kind_id());
        if (flags & WHOLE_ALWAYS) != 0 {
            true
        } else if (flags & WHOLE_STRING) != 0 {
            self.is_whole_string(node)
        } else {
            false
        }
    }

    fn new(row: &Row) -> Language {
        let grammar: tree_sitter::Language = row.grammar.into();
        let named = [
            (row.functions, Role::Item(Kind::Function)),
            (row.types, Role::Item(Kind::Type)),
            (row.values, Role::Item(Kind::Value)),
            (row.sections, Role::Item(Kind::Section)),
            (row.wraps, Role::Wrap),
            (row.spaces, Role::Space),
            (row.members, Role::Members),
            // What is an import and a list, like in Python, is mostly the import.
            (row.imports, Role::Import),
            (row.lists, Role::List),
            (row.cases, Role::Case),
        ];
        let role_of = |kind: &str| match named.iter().find(|(kinds, _)| kinds.split(' ').any(|k| k == kind)) {
            Some((_, role)) => *role,
            None if kind.contains("comment") => Role::Comment,
            None if matches!(kind, "attribute_item" | "decorator" | "inner_attribute_item") => Role::Attribute,
            None => Role::Other,
        };
        // Cap below u16::MAX so ERROR nodes (kind_id == u16::MAX) always miss and yield Role::Other / 0.
        let count = grammar.node_kind_count().min(u16::MAX as usize);
        let mut roles = Vec::with_capacity(count);
        let mut kind_flags = Vec::with_capacity(count);
        let mut has_escape_seq = false;
        for id in 0..count {
            let id = id as u16;
            let is_named = grammar.node_kind_is_named(id);
            let Some(kind) = grammar.node_kind_for_id(id) else {
                roles.push(Role::Other);
                kind_flags.push(0);
                continue;
            };
            let role = if is_named { role_of(kind) } else { Role::Other };
            roles.push(role);

            let mut flags = 0u16;
            if is_named {
                if matches!(kind, "double_quote_scalar" | "single_quote_scalar" | "block_scalar" | "raw_string_literal" | "quoted_key") {
                    flags |= WHOLE_ALWAYS;
                } else if kind == "string" {
                    flags |= WHOLE_STRING;
                }
                if matches!(role, Role::Item(_)) {
                    flags |= ITEM;
                }
                if kind.ends_with("identifier") || matches!(kind, "constant" | "name") {
                    flags |= USED_LEAF;
                } else if kind == "word" {
                    flags |= WORD_LEAF;
                }
            } else if kind.starts_with(|c: char| c.is_ascii_alphabetic()) {
                flags |= WORD;
            }
            if kind == "escape_sequence" {
                flags |= ESCAPE_SEQ;
                has_escape_seq = true;
            }
            if kind.contains("comment") {
                flags |= COMMENT;
            }
            if ["interpolation", "substitution", "expansion", "plain_scalar"].iter().any(|w| kind.contains(w)) {
                flags |= SKIP;
            }
            if ["string", "heredoc", "char_literal", "character_literal", "rune_literal", "scalar"].iter().any(|w| kind.contains(w)) {
                flags |= VALUE_ANY;
            }
            if ["integer", "float", "number", "int_literal", "decimal"].iter().any(|w| kind.contains(w)) && !kind.contains("type") {
                flags |= NUMBER;
            }
            if kind == "command_name" {
                flags |= COMMAND_NAME;
            }
            if kind.contains("parameter") {
                flags |= PARAM;
                if !kind.contains("type") {
                    flags |= PARAM_NON_TYPE;
                }
            }
            if kind.ends_with("declarator") {
                flags |= DECLARATOR;
            }
            kind_flags.push(flags);
        }
        let field = |name: &str| grammar.field_id_for_name(name);
        Language {
            f_name: field("name"),
            f_declarator: field("declarator"),
            f_pattern: field("pattern"),
            f_left: field("left"),
            f_type: field("type"),
            f_value: field("value"),
            f_default_value: field("default_value"),
            grammar,
            depth: row.depth,
            preprocessed: row.imports == C.imports,
            public: row.public,
            roles,
            kind_flags,
            has_escape_seq,
        }
    }
}

/// The language of a file, by its name.
pub fn language(path: &str) -> Option<&'static Language> {
    static READY: [OnceLock<Language>; ROWS.len()] = [const { OnceLock::new() }; ROWS.len()];
    let file = path.rsplit('/').next()?.to_lowercase();
    let ending = file.rsplit('.').next()?;
    let find = |name: &str| ROWS.iter().position(|row| row.files.split(' ').any(|f| f == name));
    let row = find(&file).or_else(|| find(ending))?;
    Some(READY[row].get_or_init(|| Language::new(&ROWS[row])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_name_in_the_table_exists_in_its_grammar() {
        for row in ROWS {
            let grammar: tree_sitter::Language = row.grammar.into();
            let lists = [row.functions, row.types, row.values, row.sections, row.wraps, row.spaces, row.members, row.lists, row.cases, row.imports];
            for kind in lists.iter().flat_map(|list| list.split_whitespace()) {
                assert_ne!(grammar.id_for_node_kind(kind, true), 0, "{} has no {kind}", row.files);
            }
        }
    }

    #[test]
    fn every_escape_sequence_kind_is_marked_whole() {
        for row in ROWS {
            let lang = Language::new(row);
            for id in 0..lang.grammar.node_kind_count() as u16 {
                if lang.grammar.node_kind_for_id(id) == Some("escape_sequence") {
                    assert_ne!(lang.flags(id) & ESCAPE_SEQ, 0, "{}: escape_sequence id {id} not marked", row.files);
                }
            }
            // ERROR kind_id (u16::MAX) always yields 0.
            assert_eq!(lang.flags(u16::MAX), 0);
        }
    }

    #[test]
    fn precomputed_kind_flags_and_field_ids_match_grammar_metadata() {
        for row in ROWS {
            let lang = Language::new(row);
            let g = &lang.grammar;
            assert_eq!(lang.f_name, g.field_id_for_name("name"));
            assert_eq!(lang.f_declarator, g.field_id_for_name("declarator"));
            assert_eq!(lang.f_pattern, g.field_id_for_name("pattern"));
            assert_eq!(lang.f_left, g.field_id_for_name("left"));
            assert_eq!(lang.f_type, g.field_id_for_name("type"));
            assert_eq!(lang.f_value, g.field_id_for_name("value"));
            assert_eq!(lang.f_default_value, g.field_id_for_name("default_value"));
            for id in 0..g.node_kind_count().min(u16::MAX as usize) as u16 {
                let f = lang.flags(id);
                let Some(k) = g.node_kind_for_id(id) else {
                    assert_eq!(f, 0);
                    continue;
                };
                let named = g.node_kind_is_named(id);
                assert_eq!((f & COMMENT) != 0, k.contains("comment"));
                assert_eq!((f & SKIP) != 0, ["interpolation", "substitution", "expansion", "plain_scalar"].iter().any(|w| k.contains(w)));
                assert_eq!((f & VALUE_ANY) != 0, ["string", "heredoc", "char_literal", "character_literal", "rune_literal", "scalar"].iter().any(|w| k.contains(w)));
                assert_eq!((f & NUMBER) != 0, ["integer", "float", "number", "int_literal", "decimal"].iter().any(|w| k.contains(w)) && !k.contains("type"));
                assert_eq!((f & WORD) != 0, !named && k.starts_with(|c: char| c.is_ascii_alphabetic()));
                assert_eq!((f & ITEM) != 0, named && matches!(lang.roles[id as usize], Role::Item(_)));
                assert_eq!((f & USED_LEAF) != 0, named && (k.ends_with("identifier") || matches!(k, "constant" | "name")));
                assert_eq!((f & WORD_LEAF) != 0, named && k == "word");
                assert_eq!((f & COMMAND_NAME) != 0, k == "command_name");
                assert_eq!((f & PARAM) != 0, k.contains("parameter"));
                assert_eq!((f & PARAM_NON_TYPE) != 0, k.contains("parameter") && !k.contains("type"));
                assert_eq!((f & DECLARATOR) != 0, k.ends_with("declarator"));
            }
        }
    }

    #[test]
    fn role_and_is_whole_match_reference_across_all_languages() {
        let ref_is_whole = |node: tree_sitter::Node| -> bool {
            if !node.is_named() {
                return false;
            }
            match node.kind() {
                "double_quote_scalar" | "single_quote_scalar" | "block_scalar" | "raw_string_literal" | "quoted_key" => true,
                "string" => node.children(&mut node.walk()).all(|kid| !kid.is_named() || kid.kind() == "escape_sequence"),
                _ => false,
            }
        };

        let samples_dir = format!("{}/tests/samples", env!("CARGO_MANIFEST_DIR"));
        let mut cases: Vec<(String, Vec<u8>)> = std::fs::read_dir(&samples_dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("queue.") && n != "queue.md"))
            .map(|p| (p.file_name().unwrap().to_str().unwrap().to_string(), std::fs::read(&p).unwrap()))
            .collect();
        cases.sort_by(|a, b| a.0.cmp(&b.0));

        // Extra string-heavy and malformed cases exercising 0, 1, 2, 3+ named children and ERROR nodes.
        let extra: &[(&str, &[u8])] = &[
            ("s.rs", b"const A: &str = \"\"; const B: &str = \"a\\nb\"; const C: &str = \"\\n\\t\\r\"; const D: &str = r#\"raw\"#; fn broken( { \"unclosed"),
            ("s.ts", b"const a = \"\"; const b = \"hello\"; const c = \"\\n\\t\"; const d = \"\\n\\t\\r\"; const e = \"a\\nb\\nc\"; const f = `x ${y} z`; const g: string = \"s\";"),
            ("s.tsx", b"const x = <div a=\"\" b=\"hi\\nthere\" c={\"\\n\\t\\r\"}>hello</div>;"),
            ("s.js", b"var a = \"\", b = 'x\\ny', c = \"\\n\\t\\r\", d = `${a}`; var broken = { [;"),
            ("s.py", b"a = \"\"\nb = \"\\n\\t\\r\"\nc = f\"hi {x} \\n there\"\nd = r\"raw\"\ndef broken(:\n"),
            ("s.go", b"package p\nvar a, b, c = \"\", \"\\n\\t\\r\", `raw`\n"),
            ("s.java", b"class A { String a = \"\", b = \"\\n\\t\\r\", c = \"hi\\nthere\"; }\n"),
            ("s.c", b"char *a = \"\", *b = \"\\n\\t\\r\", *c = \"hi\\nthere\";\n"),
            ("s.cpp", b"auto a = \"\", b = \"\\n\\t\\r\", c = R\"(raw)\";\n"),
            ("s.cs", b"class A { string a = \"\", b = \"\\n\\t\\r\", c = $\"hi {x}\"; }\n"),
            ("s.rb", b"a = \"\"\nb = \"\\n\\t\\r\"\nc = \"hi #{x}\"\n"),
            ("s.php", b"<?php $a = \"\"; $b = \"\\n\\t\\r\"; $c = \"hi $x\";\n"),
            ("s.swift", b"let a = \"\"\nlet b = \"\\n\\t\\r\"\nlet c = \"hi \\(x)\"\n"),
            ("s.kt", b"val a = \"\"\nval b = \"\\n\\t\\r\"\nval c = \"hi $x ${y}\"\n"),
            ("s.sh", b"a=\"\"; b=\"$x\"; c='hi'; d=\"$(cmd)\"\n"),
            ("s.json", b"{\"a\": \"\", \"b\": \"\\n\\t\\r\", \"c\": \"hi\\nthere\"}\n"),
            ("s.toml", b"a = \"\"\nb = \"\\n\\t\\r\"\nc = 'lit'\n\"quoted\" = \"val\"\n"),
            ("s.yaml", b"a: \"\"\nb: \"\\n\\t\\r\"\nc: 'single'\nd: |\n  block\ne: plain\n"),
            ("s.css", b"a { content: \"\"; font: \"\\n\\t\\r\"; }\n"),
        ];
        cases.extend(extra.iter().map(|(p, b)| ((*p).to_string(), b.to_vec())));

        // Verify all 19 languages are covered.
        let mut seen_langs: Vec<usize> = cases.iter().map(|(p, _)| std::ptr::from_ref(language(p).expect(p)) as usize).collect();
        seen_langs.sort_unstable();
        seen_langs.dedup();
        assert_eq!(seen_langs.len(), ROWS.len());

        for (path, text) in &cases {
            let parsed = crate::tree::parse(path, text).unwrap();
            let lang = parsed.language;
            let mut cursor = parsed.tree.root_node().walk();
            loop {
                let node = cursor.node();
                // Verify node.is_named() agrees with static grammar metadata for all non-ERROR nodes.
                assert_eq!(
                    node.is_named(),
                    node.is_error() || lang.grammar.node_kind_is_named(node.kind_id()),
                    "{path}: is_named mismatch for kind={} id={}",
                    node.kind(),
                    node.kind_id()
                );
                // Verify is_whole matches reference verbatim.
                assert_eq!(
                    lang.is_whole(node),
                    ref_is_whole(node),
                    "{path}: is_whole mismatch for kind={} range={:?}",
                    node.kind(),
                    node.byte_range()
                );
                // Verify role matches explicit is_named check.
                let ref_role = if node.is_named() { lang.roles.get(node.kind_id() as usize).copied().unwrap_or(Role::Other) } else { Role::Other };
                assert_eq!(lang.role(node), ref_role, "{path}: role mismatch for kind={}", node.kind());

                if cursor.goto_first_child() {
                    continue;
                }
                while !cursor.goto_next_sibling() {
                    if !cursor.goto_parent() {
                        break;
                    }
                }
                if cursor.node() == parsed.tree.root_node() {
                    break;
                }
            }
        }
    }
}
