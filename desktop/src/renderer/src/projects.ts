import type { Conversation, Project, Snapshot } from '@shared/types';

/** 会话所在项目的名称；不属于任何项目时返回 null */
export function projectName(snapshot: Snapshot, task: Conversation): string | null {
  return snapshot.projects.find((project) => project.path === task.project)?.name ?? null;
}

export const hasContent = (project: Project) => project.instructions !== '' || project.files.length > 0 || project.memories.length > 0;
