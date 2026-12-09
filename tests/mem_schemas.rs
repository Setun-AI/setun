use serde_json::json;
#[test]
fn strict_memory_tool_uses_disjoint_nested_variants_with_nullable_optionals() {
    let schema = setun::provider::mem_schema();
    assert_eq!(schema["function"]["name"], "mem");
    assert!(schema["function"]["parameters"]["properties"]["required_work"]["anyOf"].is_array());
    let declared:setun::mem::MemToolArgs=serde_json::from_value(json!({"operation":{"op":"todo","title":"sum","children":[],"parent_id":null},"required_work":{"spec_id":"sum_list.v1","values":[1,2,3]}})).unwrap();
    assert_eq!(declared.required_work.unwrap().values, vec![1, 2, 3]);
    let variants = schema["function"]["parameters"]["properties"]["operation"]["anyOf"]
        .as_array()
        .unwrap();
    let next = variants
        .iter()
        .find(|v| v["properties"]["op"]["const"] == "next")
        .unwrap();
    assert_eq!(next["properties"].as_object().unwrap().len(), 1);
    assert_eq!(next["additionalProperties"], false);
    let args: setun::mem::MemToolArgs =
        serde_json::from_value(json!({"operation":{"op":"show","task_id":null,"cursor":null}}))
            .unwrap();
    assert!(matches!(
        args.operation,
        setun_mem_protocol::MemOp::Show {
            task_id: None,
            cursor: None
        }
    ));
    assert!(
        serde_json::from_value::<setun::mem::MemToolArgs>(
            json!({"operation":{"op":"next","title":null}})
        )
        .is_err()
    );
}
