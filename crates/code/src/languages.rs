//! The languages, as one table. A row says what the grammar of a language calls the things that
//! Knujia knows. Everything else works the same for all of them.

use crate::Kind;
use std::sync::OnceLock;
use tree_sitter_language::LanguageFn;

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
    /// By the number of a kind of node.
    roles: Vec<Role>,
    /// 1: always a single leaf, 2: a string that is a single leaf without interpolations, 3: escape_sequence.
    wholes: Vec<u8>,
}

impl Language {
    pub fn role(&self, node: tree_sitter::Node) -> Role {
        if node.is_named() { self.roles.get(node.kind_id() as usize).copied().unwrap_or(Role::Other) } else { Role::Other }
    }

    /// Some grammars have only the quotes of a string as its children, so what is in it would be missed.
    pub fn is_whole(&self, node: tree_sitter::Node) -> bool {
        if !node.is_named() {
            return false;
        }
        match self.wholes.get(node.kind_id() as usize).copied().unwrap_or(0) {
            1 => true,
            2 => node.children(&mut node.walk()).all(|kid| !kid.is_named() || self.wholes.get(kid.kind_id() as usize).copied() == Some(3)),
            _ => false,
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
        let role = |kind: &str| match named.iter().find(|(kinds, _)| kinds.split(' ').any(|k| k == kind)) {
            Some((_, role)) => *role,
            None if kind.contains("comment") => Role::Comment,
            None if matches!(kind, "attribute_item" | "decorator" | "inner_attribute_item") => Role::Attribute,
            None => Role::Other,
        };
        let count = grammar.node_kind_count() as u16;
        let roles = (0..count).map(|id| grammar.node_kind_for_id(id).map_or(Role::Other, role)).collect();
        let wholes = (0..count)
            .map(|id| match grammar.node_kind_for_id(id) {
                Some("double_quote_scalar" | "single_quote_scalar" | "block_scalar" | "raw_string_literal" | "quoted_key") => 1,
                Some("string") => 2,
                Some("escape_sequence") => 3,
                _ => 0,
            })
            .collect();
        Language { grammar, depth: row.depth, preprocessed: row.imports == C.imports, public: row.public, roles, wholes }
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
                    assert_eq!(lang.wholes[id as usize], 3, "{}: escape_sequence id {id} not marked", row.files);
                }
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
