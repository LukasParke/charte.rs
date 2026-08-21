use std::fs;

fn dump(path: &str) {
    let source = fs::read_to_string(path).expect("read");
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_java::LANGUAGE.into())
        .expect("language");
    let tree = parser.parse(&source, None).expect("tree");
    fn walk(node: tree_sitter::Node, source: &str, depth: u32) {
        let text = &source[node.byte_range()];
        let display = if text.len() > 48 {
            format!("{}...", &text[..text.floor_char_boundary(48)])
        } else {
            text.replace('\n', "\\n")
        };
        println!(
            "{}{}  [{}:{}]",
            "  ".repeat(depth as usize),
            node.kind(),
            display,
            node.start_position().row + 1
        );
        for i in 0..node.child_count() {
            if let Some(c) = node.child(i as u32) {
                walk(c, source, depth + 1);
            }
        }
    }
    println!("===== {path} =====");
    walk(tree.root_node(), &source, 0);
}

fn main() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    dump(
        &root
            .join("test-data/java/jaxrs/basic-service/src/main/java/com/example/api/UserResource.java")
            .to_string_lossy(),
    );
    dump(
        &root
            .join("test-data/java/spring/basic-service/src/main/java/com/example/api/OrderController.java")
            .to_string_lossy(),
    );
}
