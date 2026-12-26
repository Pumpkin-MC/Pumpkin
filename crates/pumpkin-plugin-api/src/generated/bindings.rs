wit_bindgen::generate!({
    path: "wit",
    world: "plugin",
    pub_export_macro: true,
    additional_type_attributes: {
        "pumpkin:plugin/uuid@0.2.1/uuid": [#[derive(PartialEq, Eq, Hash)]],
    },
    chainable_methods: [
        "pumpkin:plugin/command@0.2.1#command",
        "pumpkin:plugin/command@0.2.1#command-node",
        "pumpkin:plugin/text@0.2.1#text-component"
    ]
});
