/**
 * What the issue views read besides the tasks (which the Tasks store holds): the projects
 * with their counts, every link between tasks, and the labels with their colours. Read on
 * mount and again on every `calendar-changed` (each task, project or link write emits it).
 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { listProjects, taskLabels, taskLinks } from '../tasks/historyApi';
import type { LabelDef, TaskLinkView } from '../tasks/historyApi';
import type { IssueLink, ProjectSummary } from './model';

export interface IssuesData {
  projects: ProjectSummary[];
  links: TaskLinkView[];
  /** The links as the model reads them. */
  modelLinks: IssueLink[];
  labels: LabelDef[];
  error: string | null;
  refresh: () => Promise<void>;
}

export function useIssuesData(): IssuesData {
  const [projects, setProjects] = useState<ProjectSummary[]>([]);
  const [links, setLinks] = useState<TaskLinkView[]>([]);
  const [labels, setLabels] = useState<LabelDef[]>([]);
  const [error, setError] = useState<string | null>(null);
  // A read that started before a newer one never writes its older result.
  const readSeq = useRef(0);

  const refresh = useCallback(async () => {
    const seq = ++readSeq.current;
    try {
      const [p, l, d] = await Promise.all([listProjects(null), taskLinks(null), taskLabels()]);
      if (seq !== readSeq.current) return;
      setProjects(p);
      setLinks(l);
      setLabels(d);
      setError(null);
    } catch (err) {
      if (seq !== readSeq.current) return;
      setError(err instanceof Error ? err.message : String(err));
    }
  }, []);

  useEffect(() => {
    void refresh();
    let active = true;
    let unlisten: (() => void) | null = null;
    listen('calendar-changed', () => { void refresh(); })
      .then(fn => { if (active) unlisten = fn; else fn(); })
      .catch(err => console.error('Failed to listen for task changes:', err));
    return () => { active = false; unlisten?.(); };
  }, [refresh]);

  // Kept until the links are read again, so the views built on them are not rebuilt each render.
  const modelLinks = useMemo<IssueLink[]>(() => links.map(l => ({ from: l.from, kind: l.kind, to: l.to })), [links]);
  return { projects, links, modelLinks, labels, error, refresh };
}
