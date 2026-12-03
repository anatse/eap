import { Box, Cloud, Cpu, Database, Layers, Workflow } from "lucide-react";

export const KIND_ICON: Record<string, typeof Cpu> = {
  provider: Cloud,
  deployment: Cpu,
  runtime: Workflow,
  profile: Box,
  image: Layers,
  registry: Database,
};
