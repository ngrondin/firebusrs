// A `json!`-style declarative macro for building the data structures
// (DataMap / DataList / DataValue) directly in Rust source using JSON syntax,
// the counterpart of the runtime parser in `crate::data::parsers`.
//
//   let m: DataMap = json!({ "name": "firebus", "port": 1900, "ok": true });
//   let l      = json!(["a", "b", "c"]);
//   let v      = json!({ "nested": { "x": [1, 2, 3] } });
//
// An object literal yields a DataMap, an array literal yields a DataList and
// any scalar yields a DataValue, so the top-level type follows the shape of
// the literal. Nested values are always normalized to DataValue.
//
// Limitation: a negative number is written with a leading '-' that is a
// separate token from the numeric literal. The macro handles negatives at the
// top level (json!(-1), json!(-2.5)), but a negative literal cannot be placed
// directly in an object or array value position ({"k": -1}, [-1]), because
// that position matches exactly one token tree. For such JSON, use the
// runtime parser instead: crate::data::parsers::parse.

// Normalizes a map key token to a &str. JSON keys are string literals, but a
// bare identifier is accepted as a convenience (it is stringified), e.g.
// json!({ key: 1 }) and json!({ "key": 1 }) are equivalent.
#[macro_export]
#[doc(hidden)]
macro_rules! json_key {
    ($k:literal) => { $k };
    ($k:ident) => { stringify!($k) };
}

// Builds the structure described by a JSON literal.
//
// Scalar handling relies on the From impls on DataValue plus Rust's literal
// type inference rather than inspecting the literal: integer literals unify
// with i64 and float literals with f64 (the only numeric From impls), so
// json!(1) is Number::Int and json!(1.5) is Number::Float.
#[macro_export]
macro_rules! json {
    // JSON null and booleans.
    (null) => { $crate::data::DataValue::Null };
    (true) => { $crate::data::DataValue::Bool(true) };
    (false) => { $crate::data::DataValue::Bool(false) };

    // Negative numbers (the minus is a separate token from the literal).
    (- $n:literal) => { $crate::data::DataValue::from(-$n) };

    // Strings and non-negative numbers.
    ($l:literal) => { $crate::data::DataValue::from($l) };

    // Arrays -> DataList.
    ([$($v:tt),* $(,)?]) => {{
        #[allow(unused_mut)]
        let mut list = $crate::data::datalist::DataList::new();
        $( list.push($crate::data::DataValue::from($crate::json!($v))); )*
        list
    }};

    // Objects -> DataMap.
    ({ $($k:tt : $v:tt),* $(,)? }) => {{
        #[allow(unused_mut)]
        let mut map = $crate::data::datamap::DataMap::new();
        $( map.put($crate::json_key!($k), $crate::data::DataValue::from($crate::json!($v))); )*
        map
    }};
}

#[cfg(test)]
mod tests {
    use crate::data::parsers;
    use crate::data::{datalist::DataList, datamap::DataMap, DataValue, Number};

    #[test]
    fn object_with_string_value() {
        // The motivating example from the request.
        let m: DataMap = json!({ "key": "value" });
        assert_eq!(m.get_string("key"), "value");
        assert_eq!(m.get("missing").get_string(), "null");
    }

    #[test]
    fn missing_key_is_none() {
        let m: DataMap = json!({ "key": "value" });
        assert!(matches!(m.get("nope"), DataValue::None));
    }

    #[test]
    fn scalar_types() {
        let m: DataMap = json!({
            "s": "text",
            "i": 42,
            "f": 1.5,
            "b": true,
            "n": null
        });
        assert!(matches!(m.get("s"), DataValue::String(ref s) if s == "text"));
        assert!(matches!(m.get("i"), DataValue::Number(Number::Int(42))));
        assert!(matches!(m.get("f"), DataValue::Number(Number::Float(1.5))));
        assert!(matches!(m.get("b"), DataValue::Bool(true)));
        assert!(matches!(m.get("n"), DataValue::Null));
    }

    #[test]
    fn top_level_scalars() {
        assert!(matches!(json!("hello"), DataValue::String(ref s) if s == "hello"));
        assert!(matches!(json!(7), DataValue::Number(Number::Int(7))));
        assert!(matches!(json!(-7), DataValue::Number(Number::Int(-7))));
        assert!(matches!(json!(2.5), DataValue::Number(Number::Float(2.5))));
        assert!(matches!(json!(-2.5), DataValue::Number(Number::Float(-2.5))));
        assert!(matches!(json!(true), DataValue::Bool(true)));
        assert!(matches!(json!(false), DataValue::Bool(false)));
        assert!(matches!(json!(null), DataValue::Null));
    }

    #[test]
    fn array_of_scalars() {
        let l: DataList = json!(["a", 1, true, null]);
        assert_eq!(l.len(), 4);
        assert!(matches!(l.get(0), DataValue::String(ref s) if s == "a"));
        assert!(matches!(l.get(1), DataValue::Number(Number::Int(1))));
        assert!(matches!(l.get(2), DataValue::Bool(true)));
        assert!(matches!(l.get(3), DataValue::Null));
    }

    #[test]
    fn nested_structures() {
        let m: DataMap = json!({
            "user": { "name": "ada", "admin": false },
            "tags": ["x", "y"],
            "scores": [1, 2, 3]
        });
        let user = m.get("user");
        assert!(matches!(user, DataValue::DataMap(_)));
        if let DataValue::DataMap(um) = user {
            assert_eq!(um.get_string("name"), "ada");
            assert!(matches!(um.get("admin"), DataValue::Bool(false)));
        }
        let tags = m.get("tags");
        assert!(matches!(tags, DataValue::DataList(_)));
        if let DataValue::DataList(tl) = tags {
            assert_eq!(tl.len(), 2);
            assert!(matches!(tl.get(1), DataValue::String(ref s) if s == "y"));
        }
    }

    #[test]
    fn empty_containers() {
        let m: DataMap = json!({});
        assert_eq!(m.get("anything").get_string(), "null");
        let l: DataList = json!([]);
        assert_eq!(l.len(), 0);
        assert!(l.is_empty());
    }

    #[test]
    fn identifier_keys() {
        let m: DataMap = json!({ name: "firebus", port: 1900 });
        assert_eq!(m.get_string("name"), "firebus");
        assert!(matches!(m.get("port"), DataValue::Number(Number::Int(1900))));
    }

    #[test]
    fn matches_runtime_parser() {
        // The macro-built structure must agree with parsing the same JSON.
        let src = r#"{ "name": "firebus", "port": 1900, "ratio": 0.5, "live": true, "tags": ["a", "b"] }"#;
        let parsed = parsers::parse(src).unwrap();
        let built = json!({
            "name": "firebus",
            "port": 1900,
            "ratio": 0.5,
            "live": true,
            "tags": ["a", "b"]
        });
        // Compare field by field (DataMap iteration order is not stable).
        // `built` is already a DataMap; `parsed` is a DataValue that must be a map.
        match &parsed {
            DataValue::DataMap(pm) => {
                assert_eq!(pm.get_string("name"), built.get_string("name"));
                assert_eq!(pm.get_string("port"), built.get_string("port"));
                assert_eq!(pm.get_string("ratio"), built.get_string("ratio"));
                assert!(matches!(pm.get("live"), DataValue::Bool(b) if *b));
                assert!(matches!(built.get("live"), DataValue::Bool(true)));
                assert_eq!(pm.get_string("tags"), built.get_string("tags"));
            }
            other => panic!("parsed is not a map, got {}", other)
        }
    }
}