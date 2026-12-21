import { useId, type ComponentProps } from "react";

type TrackerUrlProps = Pick<ComponentProps<"input">, "name" | "defaultValue" | "value" | "onChange">;

export function TrackerUrlField({ name = "trackerUrl", ...props }: TrackerUrlProps) {
  const id = useId();
  return <div className="field tracker-url-field">
    <label htmlFor={id}>Tracker URL</label>
    <input className="input" id={id} name={name} aria-describedby={id + "-hint"}
      placeholder="https://linear.app/workspace or https://github.com/org/repo/issues" {...props} />
    <span className="dim-copy" id={id + "-hint"}>Automatically link tickets by work item ID.</span>
  </div>;
}
