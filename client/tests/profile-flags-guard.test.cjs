const assert = require("node:assert/strict");
const path = require("node:path");
const test = require("node:test");
const ts = require("typescript");

const clientDir = path.resolve(__dirname, "..");
const srcDir = path.join(clientDir, "src");
const generatedDir = path.join(srcDir, "generated");
const allowedNameReaders = new Set([
  path.join(srcDir, "cli-flags.ts"),
  path.join(srcDir, "model-spec.tsx"),
]);
const allowedHomeTeamSelectValues = new Set(["draft.managerId", "selectedManagerId", "member.count"]);
const guardedTeamDialogFiles = new Set([
  path.join("src", "project-home-team.tsx"),
  path.join("src", "team-config-dialog.tsx"),
]);

function isCliProfileConfigType(type) {
  if (!type) return false;
  if (type.isUnion()) return type.types.some(member => isCliProfileConfigType(member));
  const symbol = type.aliasSymbol ?? type.getSymbol();
  if (symbol?.getName() === "CliProfileConfig") return true;
  const names = new Set(type.getProperties().map(prop => prop.getName()));
  return names.has("cli") && names.has("model") && names.has("flags") && names.has("name");
}

function isCliProfileType(type, checker, node) {
  if (!type) return false;
  if (type.isUnion()) return type.types.some(member => isCliProfileType(member, checker, node));
  const symbol = type.aliasSymbol ?? type.getSymbol();
  if (symbol?.getName() === "CliProfile") return true;
  const configProp = type.getProperty("config");
  return Boolean(configProp && isCliProfileConfigType(checker.getTypeOfSymbolAtLocation(configProp, node)));
}

function propertyKeyName(nameNode) {
  if (!nameNode) return null;
  if (ts.isIdentifier(nameNode) || ts.isStringLiteralLike(nameNode)) return nameNode.text;
  if (ts.isComputedPropertyName(nameNode) && ts.isStringLiteralLike(nameNode.expression)) {
    return nameNode.expression.text;
  }
  return null;
}

function lineNumber(sourceFile, node) {
  return sourceFile.getLineAndCharacterOfPosition(node.getStart(sourceFile)).line + 1;
}

function inspectObjectAssignmentTarget(objectLiteral, targetType, checker, sourceFile, rel, violations) {
  if (!targetType) return;
  const isConfig = isCliProfileConfigType(targetType);
  for (const prop of objectLiteral.properties) {
    if (ts.isShorthandPropertyAssignment(prop)) {
      if (isConfig && prop.name.text === "name") {
        violations.push(`${rel}:${lineNumber(sourceFile, prop)} assigns CliProfile.config.name via object destructuring`);
      }
      continue;
    }
    if (!ts.isPropertyAssignment(prop)) continue;
    const key = propertyKeyName(prop.name);
    if (!key) continue;
    if (isConfig && key === "name") {
      violations.push(`${rel}:${lineNumber(sourceFile, prop)} assigns CliProfile.config.name via object destructuring`);
      continue;
    }
    if (ts.isObjectLiteralExpression(prop.initializer)) {
      const symbol = targetType.getProperty(key);
      if (symbol) {
        const nestedType = checker.getTypeOfSymbolAtLocation(symbol, prop);
        inspectObjectAssignmentTarget(prop.initializer, nestedType, checker, sourceFile, rel, violations);
      }
    }
  }
}

function isAllowedHomeTeamSelect(node, sourceFile) {
  const valueAttr = node.attributes.properties.find(
    attr => ts.isJsxAttribute(attr) && attr.name.getText(sourceFile) === "value",
  );
  if (!valueAttr || !valueAttr.initializer || !ts.isJsxExpression(valueAttr.initializer) || !valueAttr.initializer.expression) {
    return false;
  }
  return allowedHomeTeamSelectValues.has(valueAttr.initializer.expression.getText(sourceFile));
}

function loadConfig() {
  const configPath = path.join(clientDir, "tsconfig.json");
  return ts.parseJsonConfigFileContent(
    ts.readConfigFile(configPath, ts.sys.readFile).config,
    ts.sys,
    clientDir,
  );
}

function createProgramWithOverrides(overrides = new Map()) {
  const parsed = loadConfig();
  const normalized = new Map([...overrides].map(([file, text]) => [path.resolve(file), text]));
  const rootNames = [...new Set([...parsed.fileNames.map(file => path.resolve(file)), ...normalized.keys()])];
  if (normalized.size === 0) {
    return ts.createProgram({ rootNames, options: parsed.options });
  }
  const host = ts.createCompilerHost(parsed.options);
  const origGetSourceFile = host.getSourceFile.bind(host);
  const origFileExists = host.fileExists.bind(host);
  const origReadFile = host.readFile.bind(host);
  host.getSourceFile = (fileName, languageVersion, ...rest) => {
    const abs = path.resolve(fileName);
    if (normalized.has(abs)) {
      const kind = abs.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS;
      return ts.createSourceFile(abs, normalized.get(abs), languageVersion, true, kind);
    }
    return origGetSourceFile(fileName, languageVersion, ...rest);
  };
  host.fileExists = fileName => normalized.has(path.resolve(fileName)) || origFileExists(fileName);
  host.readFile = fileName => normalized.get(path.resolve(fileName)) ?? origReadFile(fileName);
  return ts.createProgram({ rootNames, options: parsed.options, host });
}

function findProfileFlagViolations(program, filterFiles = null) {
  const checker = program.getTypeChecker();
  const violations = [];
  const only = filterFiles ? new Set([...filterFiles].map(file => path.resolve(file))) : null;

  for (const sourceFile of program.getSourceFiles()) {
    const file = path.resolve(sourceFile.fileName);
    if (only && !only.has(file)) continue;
    if (!file.startsWith(srcDir + path.sep) || file.startsWith(generatedDir + path.sep)) continue;
    if (allowedNameReaders.has(file)) continue;
    const rel = path.relative(clientDir, file);
    const visit = node => {
      if (ts.isPropertyAccessExpression(node) && node.name.text === "name") {
        if (isCliProfileConfigType(checker.getTypeAtLocation(node.expression))) {
          violations.push(`${rel}:${lineNumber(sourceFile, node)} reads CliProfile.config.name directly`);
        }
      }
      if (ts.isElementAccessExpression(node) && ts.isStringLiteralLike(node.argumentExpression) && node.argumentExpression.text === "name") {
        if (isCliProfileConfigType(checker.getTypeAtLocation(node.expression))) {
          violations.push(`${rel}:${lineNumber(sourceFile, node)} reads CliProfile.config["name"] directly`);
        }
      }
      if (ts.isObjectBindingPattern(node) && isCliProfileConfigType(checker.getTypeAtLocation(node))) {
        for (const element of node.elements) {
          const key = element.propertyName ? propertyKeyName(element.propertyName)
            : ts.isIdentifier(element.name) ? element.name.text : null;
          if (key === "name") {
            violations.push(`${rel}:${lineNumber(sourceFile, element)} destructures CliProfile.config.name directly`);
          }
        }
      }
      if (ts.isBinaryExpression(node) && node.operatorToken.kind === ts.SyntaxKind.EqualsToken
        && ts.isObjectLiteralExpression(node.left)) {
        inspectObjectAssignmentTarget(node.left, checker.getTypeAtLocation(node.right), checker, sourceFile, rel, violations);
      }
      if ((ts.isJsxOpeningElement(node) || ts.isJsxSelfClosingElement(node))
        && node.tagName.getText(sourceFile) === "Options") {
        const rowsAttr = node.attributes.properties.find(
          attr => ts.isJsxAttribute(attr) && attr.name.getText(sourceFile) === "rows",
        );
        const rowsExpr = rowsAttr && ts.isJsxAttribute(rowsAttr) && rowsAttr.initializer && ts.isJsxExpression(rowsAttr.initializer)
          ? rowsAttr.initializer.expression : null;
        if (rowsExpr) {
          const rowsType = checker.getTypeAtLocation(rowsExpr);
          const elementType = checker.getIndexTypeOfType(rowsType, ts.IndexKind.Number);
          if (isCliProfileType(elementType, checker, rowsExpr)) {
            violations.push(`${rel}:${lineNumber(sourceFile, node)} passes CliProfile[] to generic <Options>`);
          }
        }
      }
      if (guardedTeamDialogFiles.has(rel)
        && (ts.isJsxOpeningElement(node) || ts.isJsxSelfClosingElement(node))
        && node.tagName.getText(sourceFile) === "select"
        && !isAllowedHomeTeamSelect(node, sourceFile)) {
        violations.push(`${rel}:${lineNumber(sourceFile, node)} renders an unauthorized native <select> in ProjectHomeTeam`);
      }
      ts.forEachChild(node, visit);
    };
    ts.forEachChild(sourceFile, visit);
  }
  return violations;
}

test("client UI does not read CliProfile.config.name directly or use unauthorized native select in ProjectHomeTeam", () => {
  const program = createProgramWithOverrides();
  const violations = findProfileFlagViolations(program);
  assert.deepEqual(
    violations,
    [],
    "Use formatProfileName(profile), formatModelOptionText(profileToOption(...)), ProfileModelSpec, or ModelCombobox instead of raw CliProfile.config.name or native profile <select>:\n"
      + violations.join("\n"),
  );
});

test("profile flags guard catches property, element, destructuring, assignment, generic Options and select bypasses", () => {
  const badFixture = path.join(srcDir, "__guard_bad_fixture__.tsx");
  const badTeam = path.join(srcDir, "project-home-team.tsx");
  const badConfig = path.join(srcDir, "__guard_bad_config__.tsx");
  const overrides = new Map([
    [badFixture, [
      'import type { CliProfile, CliProfileConfig } from "./generated/contract";',
      "export function badReads(profile: CliProfile) {",
      "  const a = profile.config.name;",
      '  const b = profile.config["name"];',
      "  const c = profile.config[`name`];",
      "  const { name } = profile.config;",
      "  const { name: alias } = profile.config;",
      '  const { "name": quoted } = profile.config;',
      '  const { ["name"]: computed } = profile.config;',
      "  const { config: { name: nested } } = profile;",
      "  let assign1 = ''; ({ name: assign1 } = profile.config);",
      "  let assign2 = ''; ({ \"name\": assign2 } = profile.config);",
      "  let assign3 = ''; ({ [\"name\"]: assign3 } = profile.config);",
      "  let assign4 = ''; ({ config: { name: assign4 } } = profile);",
      "  return [a, b, c, name, alias, quoted, computed, nested, assign1, assign2, assign3, assign4];",
      "}",
      "export function badParam({ name }: CliProfileConfig) { return name; }",
    ].join("\n")],
    [badTeam, [
      "export function BadTeam({ draft, member, id }: { draft: { managerId: string }; member: { count: number }; id: string }) {",
      "  return <div>",
      "    <select value={draft.managerId} />",
      "    <select value={member.count} />",
      '    <select aria-label="Pick option" value={id} />',
      '    <select value="" />',
      "  </div>;",
      "}",
    ].join("\n")],
    [badConfig, [
      'import type { CliProfile } from "./generated/contract";',
      "type Named = { id: string; config: { name: string } };",
      "function Options({ rows }: { rows: Named[] }) { return <>{rows.map(r => r.config.name)}</>; }",
      "export function BadOrder({ profiles }: { profiles: CliProfile[] }) { return <Options rows={profiles} />; }",
    ].join("\n")],
  ]);
  const program = createProgramWithOverrides(overrides);
  const violations = findProfileFlagViolations(program, [badFixture, badTeam, badConfig]);
  assert.equal(violations.length, 16, "Expected all 16 synthetic bypasses to be reported:\n" + violations.join("\n"));
  assert.ok(violations.some(v => v.includes("reads CliProfile.config.name directly")));
  assert.ok(violations.filter(v => v.includes('reads CliProfile.config["name"] directly')).length === 2);
  assert.ok(violations.filter(v => v.includes("destructures CliProfile.config.name directly")).length === 6);
  assert.ok(violations.filter(v => v.includes("assigns CliProfile.config.name via object destructuring")).length === 4);
  assert.ok(violations.filter(v => v.includes("passes CliProfile[] to generic <Options>")).length === 1);
  assert.ok(violations.filter(v => v.includes("renders an unauthorized native <select> in ProjectHomeTeam")).length === 2);

  const typeCheckBadConfigEditor = path.join(srcDir, "__guard_typecheck_options__.tsx");
  const configEditorSrc = ts.sys.readFile(path.join(srcDir, "config-editor.tsx"));
  const badEditorSrc = configEditorSrc.replace(
    "<option value=\"\">Select</option>",
    "<Options rows={profiles} value={order[i]} />",
  );
  const typeProgram = createProgramWithOverrides(new Map([[path.join(srcDir, "config-editor.tsx"), badEditorSrc], [typeCheckBadConfigEditor, "export {};"]]));
  const configDiagnostics = typeProgram.getSemanticDiagnostics(typeProgram.getSourceFile(path.join(srcDir, "config-editor.tsx")));
  assert.ok(configDiagnostics.length > 0, "Passing CliProfile[] to config-editor.tsx <Options> must fail TypeScript type checking");
});
