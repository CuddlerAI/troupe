import type { ReactNode } from "react";
import { ModalDialog } from "./modal-dialog";

export function TemplateDialog({ title, className, dismissOnBackdrop = true, onClose, children }: {
  title: string; className: string; dismissOnBackdrop?: boolean; onClose(): void; children: ReactNode;
}) {
  return <ModalDialog unstyled className={className} aria-label={title} onDismiss={onClose} dismissOnBackdrop={dismissOnBackdrop}>
    {children}
  </ModalDialog>;
}
