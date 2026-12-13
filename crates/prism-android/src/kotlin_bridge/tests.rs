use super::*;
use std::collections::HashMap;

const PRISM_MEDIA_KT: &str = include_str!("../../android/app/prism/editor/PrismMedia.kt");
const PRISM_ACTIVITY_KT: &str = include_str!("../../android/app/prism/editor/PrismActivity.kt");
const MEDIA_ANDROID_RS: &str = include_str!("../media_android.rs");
const PRISM_MEDIA_OBJECT: &str = "PrismMedia";

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum KotlinValue {
    Int(i64),
    Char(char),
    Text(String),
}

impl From<i32> for KotlinValue {
    fn from(v: i32) -> Self {
        Self::Int(v.into())
    }
}

impl From<usize> for KotlinValue {
    fn from(v: usize) -> Self {
        Self::Int(i64::try_from(v).expect("a header size fits a Kotlin Long"))
    }
}

impl From<char> for KotlinValue {
    fn from(v: char) -> Self {
        Self::Char(v)
    }
}

impl From<&str> for KotlinValue {
    fn from(v: &str) -> Self {
        Self::Text(v.to_string())
    }
}

#[derive(Debug, PartialEq)]
struct JvmStaticFunction {
    jvm_signature: String,
    external: bool,
}

fn jvm_type(kotlin_type: &str) -> &'static str {
    match kotlin_type.trim_end_matches('?') {
        "Unit" => "V",
        "Int" => "I",
        "Long" => "J",
        "Boolean" => "Z",
        "String" => "Ljava/lang/String;",
        "ByteArray" => "[B",
        "LongArray" => "[J",
        "ByteBuffer" => "Ljava/nio/ByteBuffer;",
        "Array<String>" => "[Ljava/lang/String;",
        unknown => {
            panic!("the Kotlin type {unknown} has no JVM descriptor here yet: add it to jvm_type")
        }
    }
}

fn jvm_static_function(declaration: &str) -> (String, JvmStaticFunction) {
    let (modifiers, after_fun) = declaration
        .split_once("fun ")
        .expect("a @JvmStatic member is a fun");
    let (name, after_name) = after_fun
        .split_once('(')
        .expect("a fun has a parameter list");
    let (parameters, after_parameters) = after_name
        .split_once(')')
        .expect("a parameter list closes on its line");
    let parameter_descriptors: String = parameters
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| jvm_type(p.split_once(": ").expect("a parameter has a type").1))
        .collect();
    let after_parameters = after_parameters.trim_start();
    let return_type = match after_parameters.strip_prefix(':') {
        Some(r) => r
            .split_whitespace()
            .next()
            .expect("a return type follows its colon"),
        None if after_parameters.starts_with('=') => {
            panic!(
                "fun {name} has an expression body and no return type: declare its return type so this test reads it"
            )
        }
        None => "Unit",
    };
    let function = JvmStaticFunction {
        jvm_signature: format!("({parameter_descriptors}){}", jvm_type(return_type)),
        external: modifiers.split_whitespace().any(|m| m == "external"),
    };
    (name.to_string(), function)
}

fn body_of_kotlin_object<'a>(kotlin: &'a str, object: &str) -> &'a str {
    let opening = format!("\nobject {object} {{");
    let start = kotlin
        .find(&opening)
        .unwrap_or_else(|| panic!("the Kotlin source declares object {object}"))
        + opening.len();
    let mut depth = 1;
    let mut in_text = None;
    let mut chars = kotlin[start..].char_indices();
    while let Some((at, c)) = chars.next() {
        match (in_text, c) {
            (Some(_), '\\') => {
                chars.next();
            }
            (Some(quote), c) if c == quote => in_text = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => in_text = Some(c),
            (None, '{') => depth += 1,
            (None, '}') if depth == 1 => return &kotlin[start..start + at],
            (None, '}') => depth -= 1,
            (None, _) => {}
        }
    }
    panic!("object {object} closes its braces")
}

fn jvm_static_functions_of_prism_media() -> HashMap<String, JvmStaticFunction> {
    jvm_static_functions_of(body_of_kotlin_object(PRISM_MEDIA_KT, PRISM_MEDIA_OBJECT))
}

fn jvm_static_functions_of(object_body: &str) -> HashMap<String, JvmStaticFunction> {
    let mut lines = object_body.lines().map(str::trim);
    let mut functions = HashMap::new();
    while let Some(line) = lines.next() {
        if line == "@JvmStatic" {
            let declaration = lines.next().expect("@JvmStatic annotates the next line");
            let (name, function) = jvm_static_function(declaration);
            assert!(
                functions.insert(name.clone(), function).is_none(),
                "PrismMedia declares {name} once"
            );
        }
    }
    functions
}

fn kotlin_value(literal: &str) -> KotlinValue {
    if let Some(text) = literal.strip_prefix('"').and_then(|l| l.strip_suffix('"')) {
        return KotlinValue::Text(text.to_string());
    }
    if let Some(char_literal) = literal
        .strip_prefix('\'')
        .and_then(|l| l.strip_suffix('\''))
    {
        let c = match char_literal.strip_prefix("\\u") {
            Some(hex) => char::from_u32(u32::from_str_radix(hex, 16).expect("a \\u escape is hex"))
                .expect("a char"),
            None => char_literal
                .chars()
                .next()
                .expect("a char literal holds a char"),
        };
        return KotlinValue::Char(c);
    }
    let digits = literal.trim_end_matches('L').replace('_', "");
    let (negative, magnitude) = match digits.strip_prefix('-') {
        Some(m) => (true, m.to_string()),
        None => (false, digits),
    };
    let magnitude = match magnitude.strip_prefix("0x") {
        Some(hex) => i64::from_str_radix(hex, 16),
        None => magnitude.parse(),
    }
    .unwrap_or_else(|e| panic!("{literal} is not a Kotlin literal this test reads: {e}"));
    KotlinValue::Int(if negative { -magnitude } else { magnitude })
}

fn constant_literals_of_prism_media() -> HashMap<&'static str, &'static str> {
    constant_literals_of(body_of_kotlin_object(PRISM_MEDIA_KT, PRISM_MEDIA_OBJECT))
}

fn constant_literals_of(object_body: &str) -> HashMap<&str, &str> {
    object_body
        .lines()
        .filter_map(|line| line.trim().split_once("const val "))
        .map(|(_, assignment)| {
            let (name, literal) = assignment
                .split_once(" = ")
                .expect("a const val is assigned");
            (name, literal.trim())
        })
        .collect()
}

fn body_of_kotlin_function<'a>(source: &'a str, name: &str) -> &'a str {
    let start = source
        .find(&format!("fun {name}("))
        .unwrap_or_else(|| panic!("Kotlin declares fun {name}"));
    let body = &source[start..];
    &body[..body
        .find("\n    }")
        .expect("a member function ends at its closing brace")]
}

#[test]
fn every_kotlin_method_rust_calls_is_a_jvm_static_function_of_prism_media_with_that_signature() {
    let kotlin = jvm_static_functions_of_prism_media();
    for method in EVERY_KOTLIN_METHOD {
        let expected = JvmStaticFunction {
            jvm_signature: method.jvm_signature.to_string(),
            external: false,
        };
        assert_eq!(
            kotlin.get(method.name),
            Some(&expected),
            "PrismMedia.{} as Rust calls it",
            method.name
        );
    }
}

#[test]
fn every_jvm_static_function_of_prism_media_is_called_by_rust_or_exported_by_it() {
    let called: Vec<&str> = EVERY_KOTLIN_METHOD.iter().map(|m| m.name).collect();
    let exported: Vec<&str> = EVERY_NATIVE_EXPORT.iter().map(|n| n.name).collect();
    for (name, function) in jvm_static_functions_of_prism_media() {
        let table = if function.external {
            &exported
        } else {
            &called
        };
        assert!(
            table.contains(&name.as_str()),
            "PrismMedia.{name} is in the Rust table of the bridge"
        );
    }
}

#[test]
fn every_native_export_is_an_external_of_prism_media_that_rust_exports_and_the_activity_reaches() {
    let kotlin = jvm_static_functions_of_prism_media();
    let (package, class) = KOTLIN_BRIDGE_CLASS
        .rsplit_once('.')
        .expect("the bridge class is in a package");
    assert!(
        PRISM_MEDIA_KT.starts_with(&format!("package {package}\n")),
        "PrismMedia.kt is in {package}"
    );
    assert!(
        PRISM_MEDIA_KT.contains(&format!("\nobject {class} {{")),
        "PrismMedia.kt declares object {class}"
    );
    for native in EVERY_NATIVE_EXPORT {
        let expected = JvmStaticFunction {
            jvm_signature: "()V".to_string(),
            external: true,
        };
        assert_eq!(
            kotlin.get(native.name),
            Some(&expected),
            "PrismMedia declares external fun {}()",
            native.name
        );
        let symbol = format!(
            "fn Java_{}_{}<",
            KOTLIN_BRIDGE_CLASS.replace('.', "_"),
            native.name
        );
        assert!(
            MEDIA_ANDROID_RS.contains(&symbol),
            "media_android.rs exports {symbol}"
        );
        let forwarder = body_of_kotlin_function(PRISM_MEDIA_KT, native.kotlin_forwarder);
        assert!(
            forwarder.contains(&format!("{}()", native.name)),
            "PrismMedia.{} calls {}",
            native.kotlin_forwarder,
            native.name
        );
        let call = format!("{class}.{}(", native.kotlin_forwarder);
        assert!(
            PRISM_ACTIVITY_KT.contains(&call),
            "PrismActivity calls {call}"
        );
    }
}

#[test]
fn every_constant_shared_with_kotlin_has_the_same_value_in_prism_media() {
    let kotlin = constant_literals_of_prism_media();
    for (name, value) in every_constant_shared_with_kotlin() {
        assert_eq!(
            kotlin.get(name).map(|l| kotlin_value(l)),
            Some(value),
            "PrismMedia.{name} as Rust reads it"
        );
    }
}

#[test]
#[should_panic(
    expected = "fun later has an expression body and no return type: declare its return type"
)]
fn a_jvm_static_fun_with_an_expression_body_and_no_return_type_panics_asking_to_declare_it() {
    let kotlin =
        "\nobject PrismMedia {\n    @JvmStatic\n    fun later(id: Long) = schedule(id)\n}\n";
    jvm_static_functions_of(body_of_kotlin_object(kotlin, PRISM_MEDIA_OBJECT));
}

#[test]
fn only_declarations_inside_the_braces_of_object_prism_media_are_collected() {
    let kotlin = concat!(
        "const val OUTSIDE_BEFORE = 1\n",
        "@JvmStatic\nfun before(): Int = 1\n",
        "\nobject PrismMedia {\n",
        "    const val INSIDE = 2\n",
        "    private val brace = \"}\"\n",
        "    @JvmStatic\n    fun inside(n: Int): Long {\n        return n.toLong()\n    }\n",
        "}\n",
        "const val OUTSIDE_AFTER = 3\n",
        "object Other {\n    @JvmStatic\n    fun after() {}\n}\n",
    );
    let object = body_of_kotlin_object(kotlin, PRISM_MEDIA_OBJECT);
    let functions: Vec<String> = jvm_static_functions_of(object).into_keys().collect();
    assert_eq!(functions, ["inside"]);
    let constants: Vec<&str> = constant_literals_of(object).into_keys().collect();
    assert_eq!(constants, ["INSIDE"]);
}
