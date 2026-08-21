use std::fs;

fn walk(node: tree_sitter::Node, source: &str, depth: usize) {
    let text: String = source[node.byte_range()].chars().take(50).collect();
    let text = text.replace('\n', "\\n");
    println!(
        "{}{} {} [{}-{}]",
        "  ".repeat(depth),
        node.kind(),
        text,
        node.start_position().row + 1,
        node.end_position().row + 1
    );
    if depth >= 12 {
        return;
    }
    let mut cursor = node.walk();
    for (index, child) in node.children(&mut cursor).enumerate() {
        let field = node.field_name_for_child(index as u32).unwrap_or("");
        if !field.is_empty() {
            println!("{}   <{}>", "  ".repeat(depth), field);
        }
        walk(child, source, depth + 1);
    }
}

fn main() {
    for path in [
        "test-data/rust/axum/basic-service/src/main.rs",
        "test-data/rust/actix/basic-service/src/main.rs",
    ] {
        let source = fs::read_to_string(path).unwrap();
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(&source, None).unwrap();
        println!("===== {path} =====");
        walk(tree.root_node(), &source, 0);
    }
}
