import { useId, useState } from "react";
import { flushSync } from "react-dom";

export function requiredText(value: string, message: string) {
  return value.trim() ? undefined : message;
}

export function requiredPath(value: string, message: string) {
  if (!value.trim()) return message;
  if (/\p{Cc}/u.test(value)) return "Enter a path without control characters.";
}

export function gitBranchError(value: string, { required = true } = {}) {
  if (required && !value.trim()) return "Enter an integration branch.";
  if (!value) return;
  const invalidPart = value.split("/").some(part => !part || part.startsWith(".") || part.endsWith(".lock"));
  if (invalidPart || value === "@" || value === "HEAD" || value.startsWith("-") || value.endsWith(".")
    || value.includes("..") || value.includes("@{") || /[\p{Cc}\s~^:?*\[\\]/u.test(value)) {
    return "Enter a valid Git branch name, such as main or feature/my-branch.";
  }
}

export function focusFirstInvalid(form: HTMLFormElement, errors: Readonly<Record<string, string | undefined>>) {
  for (const control of form.querySelectorAll<HTMLElement>("[data-validation-field]")) {
    const key = control.dataset.validationField;
    if (key && errors[key] && !control.matches(":disabled")) {
      control.focus();
      return;
    }
  }
}

export function useFormValidation<K extends string>(errors: Record<K, string | undefined>) {
  const prefix = useId();
  const [touched, setTouched] = useState<ReadonlySet<K>>(() => new Set());
  const error = (key: K) => touched.has(key) ? errors[key] : undefined;
  const errorId = (key: K) => `${prefix}-${key}-error`;
  function touch(key: K) {
    setTouched(previous => previous.has(key) ? previous : new Set(previous).add(key));
  }
  function target(key: K, describedBy?: string) {
    const invalid = Boolean(error(key));
    return {
      "data-validation-field": key,
      "data-invalid": invalid || undefined,
      "aria-describedby": invalid ? [describedBy, errorId(key)].filter(Boolean).join(" ") : describedBy,
    };
  }
  function field(key: K, describedBy?: string) {
    const attrs = target(key, describedBy);
    return {
      ...attrs,
      "aria-invalid": attrs["data-invalid"],
      onBlur: () => touch(key),
    };
  }
  function validate(form: HTMLFormElement) {
    const keys = Object.keys(errors) as K[];
    if (!keys.some(key => errors[key])) return true;
    flushSync(() => setTouched(new Set(keys)));
    focusFirstInvalid(form, errors);
    return false;
  }
  function reset() {
    setTouched(previous => previous.size ? new Set() : previous);
  }
  return { field, target, error, errorId, validate, touch, reset };
}
