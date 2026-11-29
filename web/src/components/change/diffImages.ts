import type { FileChange } from "@/api";

/// The extensions the preview registry already treats as images (the one list, so the diff cannot drift); the diff view reuses the same set so a
/// file the blob page previews is not the one file the diff refuses to show.
export function isImagePath(path: string): boolean {
  return /\.(png|jpe?g|gif|webp|svg|bmp|ico|avif)$/i.test(path);
}

export interface ImageSide {
  label: string;
  path: string;
  ref: string;
}

/// Which real blobs an image change has: an added file only has its new side, a deleted one only its
/// old, and a modified or renamed one shows both so the change is visible as a change, not one picture.
export function imageSides(file: Pick<FileChange, "kind" | "path" | "from">, oldRef: string, newRef: string): ImageSide[] {
  switch (file.kind) {
    case "added":
      return [{ label: "Added", path: file.path, ref: newRef }];
    case "deleted":
      return [{ label: "Deleted", path: file.from ?? file.path, ref: oldRef }];
    default:
      return [
        { label: "Before", path: file.from ?? file.path, ref: oldRef },
        { label: "After", path: file.path, ref: newRef },
      ];
  }
}
