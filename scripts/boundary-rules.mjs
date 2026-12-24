const outerAttributes = { not: { kind: "attribute_item, line_comment, block_comment" } };
const testAttribute = {
  any: [
    { pattern: "#[cfg(test)]" },
    { pattern: "#[cfg(all($$$BEFORE, test, $$$AFTER))]" },
    { pattern: "#[cfg(all($$$BEFORE, test))]" },
    { kind: "attribute_item", regex: "^#\\[\\s*(?:[\\w]+\\s*::\\s*)*test\\s*(?:\\(|\\])" },
  ],
};
const inTestCode = {
  inside: {
    any: [
      { follows: { ...testAttribute, stopBy: outerAttributes } },
      { kind: "source_file, declaration_list, block", has: { pattern: "#![cfg(test)]" } },
      testAttribute,
      { kind: "attribute_item", precedes: { ...testAttribute, stopBy: outerAttributes } },
    ],
    stopBy: "end",
  },
};

const importedName = {
  inside: { kind: "use_declaration", stopBy: "end" },
  not: { inside: { kind: "use_as_clause", field: "alias" } },
};
const macroArgumentPath = {
  follows: { regex: /^(?:\(|\[|\{|,|=)$/.source },
  precedes: { regex: "^::$" },
  inside: {
    kind: "token_tree",
    inside: {
      kind: "macro_invocation",
      has: { field: "macro", regex: "^(?:(?:::)?std::)?(?:dbg|format)$" },
    },
  },
};
const pathOrImport = {
  any: [
    importedName,
    macroArgumentPath,
    { inside: { kind: "extern_crate_declaration", field: "name" } },
    { inside: { kind: "scoped_identifier, scoped_type_identifier", field: "path" } },
    { inside: { kind: "scoped_identifier", regex: "^::", not: { has: { field: "path", regex: "." } } } },
  ],
};

function dependency(name) {
  return { kind: "identifier", regex: `^(?:r#)?${name}$`, ...pathOrImport };
}

const localPath = { field: "path", regex: "^(?:crate|super)(?:\\s*::\\s*super)*$" };
const owningUseList = {
  kind: "scoped_use_list",
  not: { has: { field: "path", regex: "^(?:r#)?hc$" } },
};
const hcModule = {
  kind: "identifier",
  regex: "^(?:r#)?hc$",
  any: [
    { inside: { kind: "scoped_identifier, scoped_type_identifier", has: localPath } },
    {
      inside: { kind: "scoped_use_list", has: localPath, stopBy: owningUseList },
      not: { any: [
        { inside: { kind: "scoped_identifier", field: "name" } },
        { inside: { kind: "use_as_clause", field: "alias" } },
      ] },
    },
  ],
};
const peer = {
  any: [
    dependency("peer"),
    { kind: "identifier", regex: "^(?:r#)?Peer$", ...pathOrImport },
    { kind: "type_identifier", regex: "^(?:r#)?Peer$" },
  ],
};

const cliOrderName = { regex: "^cliOrder$" };
const cliOrderString = { kind: "string", has: { kind: "string_fragment", ...cliOrderName } };
const teamCliOrderType = {
  kind: "lookup_type",
  all: [
    { has: { kind: "type_identifier", regex: "^TeamRole$" } },
    { has: { kind: "literal_type", has: cliOrderString } },
  ],
};
const cliOrderKey = {
  any: [cliOrderName, cliOrderString, { kind: "computed_property_name", has: cliOrderString }],
};
const cliOrderTarget = {
  any: [
    cliOrderName,
    { kind: "member_expression", has: { field: "property", ...cliOrderName } },
    { kind: "subscript_expression", has: { field: "index", ...cliOrderString } },
  ],
};
const valueWrappers = { kind: "as_expression, satisfies_expression, parenthesized_expression, non_null_expression, ternary_expression" };
function valueOf(kind, field, targetField, target) {
  return { inside: { kind, field, has: { field: targetField, ...target }, stopBy: { not: valueWrappers } } };
}

function doubleAssertion(language) {
  const unknown = { kind: "predefined_type", regex: "^unknown$", stopBy: { not: { kind: "parenthesized_type" } } };
  const wrappers = { kind: "parenthesized_expression, non_null_expression, satisfies_expression, await_expression" };
  const inner = [{ kind: "as_expression", has: unknown }];
  if (language === "TypeScript") inner.push({ kind: "type_assertion", has: { kind: "type_arguments", has: unknown } });
  return {
    kind: inner.map(rule => rule.kind).join(", "),
    has: { any: inner, stopBy: { not: wrappers } },
  };
}

function unwrapExpression(language, inner) {
  const wrappers = language === "TypeScript"
    ? "parenthesized_expression, non_null_expression, as_expression, satisfies_expression, type_assertion"
    : "parenthesized_expression, non_null_expression, as_expression, satisfies_expression";
  return {
    any: [
      inner,
      {
        kind: wrappers,
        has: { ...inner, stopBy: { not: { kind: wrappers } } },
      },
    ],
  };
}

function querySelectorNullAssert(language) {
  const querySelectorCall = {
    kind: "call_expression",
    has: {
      field: "function",
      kind: "member_expression",
      has: { field: "property", kind: "property_identifier", regex: "^querySelector$" },
    },
  };
  const nullish = { any: [{ kind: "null" }, { kind: "undefined" }] };
  const qsArg = unwrapExpression(language, querySelectorCall);
  const nullArg = unwrapExpression(language, nullish);
  const arg = (position, rule) => ({
    ...rule,
    nthChild: { position, ofRule: { not: { kind: "comment" } } },
  });
  return {
    kind: "call_expression",
    all: [
      {
        has: {
          field: "function",
          kind: "member_expression",
          all: [
            {
              has: {
                field: "object",
                any: [
                  { kind: "identifier", regex: "^assert$" },
                  {
                    kind: "member_expression",
                    all: [
                      { has: { field: "object", kind: "identifier", regex: "^assert$" } },
                      { has: { field: "property", kind: "property_identifier", regex: "^strict$" } },
                    ],
                  },
                ],
              },
            },
            {
              has: {
                field: "property",
                kind: "property_identifier",
                regex: "^(?:strictEqual|equal|notStrictEqual|notEqual)$",
              },
            },
          ],
        },
      },
      {
        has: {
          field: "arguments",
          any: [
            { all: [{ has: arg(1, qsArg) }, { has: arg(2, nullArg) }] },
            { all: [{ has: arg(1, nullArg) }, { has: arg(2, qsArg) }] },
          ],
        },
      },
    ],
  };
}

export const layoutEffectFix = "Do not use useLayoutEffect in place of useEffect for asynchronous requests or non-DOM effects. Use useSyncExternalStore to subscribe to external stores or use event callbacks.";

export const boundaryRules = [
  {
    id: "control-async",
    scope: "crates/trp/src/{control.rs,control/**/*.rs}",
    language: "Rust",
    checks: [{
      id: "blocking-wait",
      rule: {
        kind: "call_expression",
        has: { field: "function", regex: "(?:^|::|\\.)\\s*(?:thread\\s*::\\s*scope|block_on)$" },
        not: inTestCode,
      },
      fix: "Keep the control LocalSet responsive. Release State and SQL transactions, then await remote I/O. Start runtimes only at CLI entry points.",
    }],
  },
  {
    id: "cli-parsers-pure",
    scope: "crates/trp/src/cli_parsers/**/*.rs",
    language: "Rust",
    debtFile: "scripts/boundary-debt.json",
    checks: [
      { id: "rusqlite", rule: dependency("rusqlite"), fix: "Pure parsers cannot use rusqlite. Move database access to the orchestration layer outside cli_parsers/" },
      { id: "tokio", rule: dependency("tokio"), fix: "Pure parsers cannot use tokio. Move async work to the orchestration layer outside cli_parsers/" },
      { id: "crate-hc", rule: hcModule, fix: "Pure parsers cannot use crate::hc. Move herdr-core calls to the orchestration layer outside cli_parsers/" },
      { id: "peer", rule: peer, fix: "Pure parsers cannot use Peer. Move connection and relay logic to the orchestration layer outside cli_parsers/" },
      { id: "async-fn", rule: { kind: "function_modifiers", has: { regex: "^async$" } }, fix: "Pure parsers cannot declare async fn. Move async work to the orchestration layer outside cli_parsers/" },
    ].map(check => ({ ...check, rule: { all: [check.rule, { not: inTestCode }] } })),
  },
  {
    id: "client-hooks",
    scope: "client/src/**/*.{ts,tsx}",
    language: ["TypeScript", "Tsx"],
    debtFile: "scripts/use-effect-debt.json",
    perHunk: true,
    checks: [{
      id: "use-effect",
      rule: {
        any: [{ pattern: "useEffect" }, { pattern: "React.useEffect" }],
        inside: { kind: "call_expression", field: "function" },
      },
      fix: "Avoid new useEffect calls. Derive data during render, trigger actions in event callbacks, subscribe explicitly with useSyncExternalStore or manage shared state with Zustand.",
    }, {
      id: "use-layout-effect",
      rule: {
        any: [{ pattern: "useLayoutEffect" }, { pattern: "React.useLayoutEffect" }],
        inside: { kind: "call_expression", field: "function" },
      },
      fix: layoutEffectFix,
    }],
  },
  {
    id: "client-test-types",
    scope: "client/tests/**/*.{ts,tsx}",
    language: ["TypeScript", "Tsx"],
    debtFile: "scripts/test-type-escape-debt.json",
    perHunk: true,
    checks: [
      {
        id: "explicit-any",
        rule: { kind: "predefined_type", regex: "^any$" },
        fix: "Avoid new explicit any in tests. Use a minimal interface, explicit type or narrowed unknown.",
      },
      {
        id: "as-unknown-as",
        rule: doubleAssertion,
        fix: "Avoid new as unknown as casts in tests. Narrow production inputs to a minimal interface or type fixtures explicitly.",
      },
    ],
  },
  {
    id: "happy-dom-query",
    scope: "client/tests/*.{ts,tsx}",
    language: ["TypeScript", "Tsx"],
    debtFile: "scripts/happy-dom-query-debt.json",
    perHunk: true,
    checks: [{
      id: "query-selector-null",
      rule: querySelectorNullAssert,
      fix: "Do not pass a querySelector(...) node directly to assert.equal/strictEqual/notEqual/notStrictEqual against null or undefined; use assert.equal(el.querySelectorAll(...).length, 0) or assert.ok(!el.querySelector(...)).",
    }],
  },
  {
    id: "client-model-order",
    scope: "client/src/**/*.{ts,tsx}",
    language: ["TypeScript", "Tsx"],
    debtFile: "scripts/cli-order-debt.json",
    checks: [{
      id: "multi-profile-array",
      rule: {
        kind: "array",
        has: { any: [
          { kind: "spread_element" },
          { nthChild: { position: 2, ofRule: { not: { kind: "comment" } } } },
        ] },
        any: [
          valueOf("pair", "value", "key", cliOrderKey),
          valueOf("variable_declarator, required_parameter, public_field_definition", "value", "type", { has: teamCliOrderType }),
          { inside: { kind: "as_expression, satisfies_expression", has: teamCliOrderType, stopBy: { not: valueWrappers } } },
          valueOf("variable_declarator, public_field_definition", "value", "name", cliOrderKey),
          valueOf("required_parameter", "value", "pattern", cliOrderName),
          valueOf("assignment_expression, augmented_assignment_expression", "right", "left", cliOrderTarget),
        ],
      },
      fix: "Build multi-level cliOrder with buildCliOrder in model-spec.tsx to filter stale Profiles, deduplicate and limit to 5 entries.",
    }],
  },
];
