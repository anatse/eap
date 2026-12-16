import { useMemo } from "react";
import { AlertTriangle, File, Folder } from "lucide-react";
import type { FileChange } from "@/api";

const KIND_DOT: Record<FileChange["kind"], string> = {
  added: "text-green-600",
  deleted: "text-red-600",
  modified: "text-amber-600",
  renamed: "text-blue-600",
  copied: "text-blue-600",
};

const KIND_LETTER: Record<FileChange["kind"], string> = {
  added: "A",
  deleted: "D",
  modified: "M",
  renamed: "R",
  copied: "C",
};

interface TreeNode {
  name: string;
  path: string;
  dirs: Map<string, TreeNode>;
  file?: FileChange;
}

function buildTree(files: FileChange[]): TreeNode {
  const root: TreeNode = { name: "", path: "", dirs: new Map() };
  for (const file of files) {
    const parts = file.path.split("/");
    let node = root;
    parts.forEach((part, i) => {
      const isLast = i === parts.length - 1;
      let next = node.dirs.get(part);
      if (!next) {
        next = { name: part, path: parts.slice(0, i + 1).join("/"), dirs: new Map() };
        node.dirs.set(part, next);
      }
      if (isLast) next.file = file;
      node = next;
    });
  }
  return root;
}

/// A real directory tree over an `MrDiff`'s changed files (Bitbucket's
/// own "Diff" tab layout: a file tree on the left, the selected file's
/// diff on the right) -- built client-side from each file's own flat
/// `path`, since the backend's diff response has no tree shape of its
/// own to reuse (`diff_tree`'s real unit is "changed paths", not a
/// directory listing).
export function DiffFileTree({ files, selected, onSelect }: { files: FileChange[]; selected: string | null; onSelect: (path: string) => void }) {
  const tree = useMemo(() => buildTree(files), [files]);

  return (
    <nav className="flex flex-col gap-0.5 text-sm">
      <TreeNodeRow node={tree} depth={0} selected={selected} onSelect={onSelect} />
    </nav>
  );
}

function TreeNodeRow({ node, depth, selected, onSelect }: { node: TreeNode; depth: number; selected: string | null; onSelect: (path: string) => void }) {
  const entries = [...node.dirs.values()].sort((a, b) => {
    const aIsDir = !a.file;
    const bIsDir = !b.file;
    if (aIsDir !== bIsDir) return aIsDir ? -1 : 1;
    return a.name.localeCompare(b.name);
  });

  return (
    <>
      {entries.map((child) => {
        if (child.file) {
          const isSelected = selected === child.file.path;
          return (
            <button
              key={child.path}
              type="button"
              onClick={() => onSelect(child.file!.path)}
              style={{ paddingLeft: `${depth * 0.9 + 0.5}rem` }}
              className={`flex items-center gap-1.5 rounded-md py-1 pr-2 text-left font-mono text-xs hover:bg-muted/70 ${
                isSelected ? "bg-muted font-medium text-foreground" : "text-muted-foreground"
              }`}
              title={child.file.path}
            >
              <File className="size-3.5 shrink-0" />
              <span className="min-w-0 flex-1 truncate">{child.name}</span>
              {child.file.truncated && (
                <span title="Open the file to review its content in pages">
                  <AlertTriangle className="size-3 shrink-0 text-amber-600" />
                </span>
              )}
              <span className={`shrink-0 font-sans text-[0.65rem] font-bold ${KIND_DOT[child.file.kind]}`}>{KIND_LETTER[child.file.kind]}</span>
            </button>
          );
        }
        return (
          <div key={child.path}>
            <div style={{ paddingLeft: `${depth * 0.9 + 0.5}rem` }} className="flex items-center gap-1.5 py-1 pr-2 text-xs font-medium text-muted-foreground">
              <Folder className="size-3.5 shrink-0" />
              <span className="min-w-0 flex-1 truncate">{child.name}</span>
            </div>
            <TreeNodeRow node={child} depth={depth + 1} selected={selected} onSelect={onSelect} />
          </div>
        );
      })}
    </>
  );
}
