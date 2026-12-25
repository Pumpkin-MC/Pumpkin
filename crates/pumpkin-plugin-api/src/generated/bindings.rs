wit_bindgen::generate!({
    path: "wit",
    world: "plugin",
    pub_export_macro: true,
    additional_type_attributes: {
        "pumpkin:plugin/uuid@0.3.0/uuid": [#[derive(PartialEq, Eq, Hash)]],
    },
    chainable_methods: [
        "pumpkin:plugin/command@0.3.0#command",
        "pumpkin:plugin/command@0.3.0#command-node",
        "pumpkin:plugin/text@0.3.0#text-component"
    ]
});
