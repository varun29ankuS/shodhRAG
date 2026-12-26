import React, { useMemo } from 'react';
import { ChevronRight, CornerDownRight, ListChecks, RefreshCw, Settings2 } from 'lucide-react';
import { cn } from '../../lib/utils';
import { MessageContentRenderer } from '../ask/MessageContentRenderer';
import type { SearchHit } from '../ask/types';
import { ReasoningPanel } from './ReasoningPanel';
import { RuntimeCard } from './RuntimeCard';
import { Spinner, StepLine } from './StepLine';
import { ApprovalPrompt } from './ApprovalPrompt';
import { answerIncomplete, outputStarted, currentStep, interimBlocks, isLive, notAnswerBlocks, pendingApproval, showsGroundingChip, supersededBlocks } from './reducer';
import type { TranscriptBlock, TranscriptState } from './reducer';
import { workFold } from './workSummary';
import { runSummary } from './runSummary';
import { RunPanel } from './RunPanel';
import { revisionText } from './revisionText';
import type { GroundingReport } from './events';
import { answerReport, checksForMessage } from './grounding';
import { GroundingChip } from './GroundingFlags';
import type { CiteInstead } from './GroundingFlags';
import { ProviderErrorCard } from '../modelPicker/ProviderErrorCard';
import type { ProviderErrorActions } from '../modelPicker/ProviderErrorCard';
import { answeredByLine } from '../modelPicker/fallbackChain';
import { useChatWait } from '../builtinModel/builtinApi';
import { tr } from '../../i18n/tr';

/** Why a fallback model answered, as the note under the answer says it. */

const FOCUS_RING =
  'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-shodh-ground';

interface TranscriptProps {
  transcript: TranscriptState;
  /** Citation targets built from the run's passages. */
  hits: readonly SearchHit[];
  activeCitation?: number | null;
  onOpenCitation: (hit: SearchHit, trigger: HTMLElement) => void;
  onDecide?: (stepId: string, approved: boolean, forConversation?: boolean, reviewToken?: string) => void;
  onRuntimeInstalled: () => void;
  onOpenSettings: () => void;
  artifacts?: any[];
  onOpenArtifact?: (artifactId: string) => void;
  /** Dense variant for the conversation dock. */
  compact?: boolean;
  /** Retry and fallback for a provider failure (the newest answer in Ask only). */
  providerActions?: ProviderErrorActions | null;
  /**
   * Rewrites a miscited claim of the finished answer to cite the passage that
   * supports it ("Cite N instead"); absent where the answer cannot be changed.
   */
  onCiteInstead?: CiteInstead;
  /**
   * The host shows the pending approval above its composer (Ask, the floating chat), so it
   * is not repeated here. Otherwise it shows under the folded steps line.
   */
  approvalsDocked?: boolean;
}

/** A live "what is happening now" row with a spinner. */
function ActivityRow({ text, compact }: { text: string; compact: boolean }) {
  return (
    <div className={cn('ask-rise flex items-center gap-2 text-shodh-text-muted', compact ? 'text-small' : 'text-body')}>
      <Spinner />
      <span className="ask-breathe-soft">{text}</span>
    </div>
  );
}

/** A follow-up turn: a live row while it runs, a static record once the run is over. */
function RevisionRow({ block, compact, live }: { block: Extract<TranscriptBlock, { kind: 'revision' }>; compact: boolean; live: boolean }) {
  const Icon = live ? RefreshCw : ListChecks;
  return (
    <p className={cn('ask-rise flex items-start gap-2 text-shodh-text-muted', compact ? 'text-caption' : 'text-small')}>
      <Icon className={cn('w-3.5 h-3.5 mt-0.5 shrink-0', live ? 'text-shodh-accent-text' : 'text-shodh-text-muted')} aria-hidden="true" />
      <span className="min-w-0 break-words">{revisionText(block.reason, block.flagged, block.missingNeeds, live)}</span>
    </p>
  );
}

/** The report whose claims come from `messageId` (a draft's own round). */
function reportFor(groundings: readonly GroundingReport[], messageId: string): GroundingReport | null {
  for (let i = groundings.length - 1; i >= 0; i--) {
    if (groundings[i].messageIds.includes(messageId)) return groundings[i];
  }
  return null;
}

/**
 * One agent turn as a live transcript: answer text (with citation pills),
 * tool steps with their results, steering messages, approvals, and the
 * run's outcome. Every row comes from a real event.
 */
export function Transcript({
  transcript,
  hits,
  activeCitation = null,
  onOpenCitation,
  onDecide,
  onRuntimeInstalled,
  onOpenSettings,
  artifacts,
  onOpenArtifact,
  compact = false,
  providerActions = null,
  onCiteInstead,
  approvalsDocked = false,
}: TranscriptProps) {
  const live = isLive(transcript);
  const citeInstead = live ? undefined : onCiteInstead;
  const step = currentStep(transcript);
  const lastBlock = transcript.blocks[transcript.blocks.length - 1];
  const superseded = useMemo(() => supersededBlocks(transcript), [transcript]);
  // Working notes before tool calls stay where they streamed, styled as notes, never as answer.
  const notes = useMemo(() => interimBlocks(transcript), [transcript]);
  const excluded = useMemo(() => notAnswerBlocks(transcript), [transcript]);
  const textBlocks = useMemo(
    () => transcript.blocks.filter(b => b.kind === 'text' && !excluded.has(b.id)).length,
    [transcript.blocks, excluded],
  );
  const answer = useMemo(() => answerReport(transcript.groundings), [transcript.groundings]);
  // A replaced block after the answer is a follow-up reply that did not
  // replace it (e.g. "nothing more found"); one before it is an earlier draft.
  const answerBlockIndex = useMemo(() => {
    for (let i = transcript.blocks.length - 1; i >= 0; i--) {
      const b = transcript.blocks[i];
      if (b.kind === 'text' && !excluded.has(b.id)) return i;
    }
    return -1;
  }, [transcript.blocks, excluded]);
  let textSeen = 0;
  // The answer's working folds into one line (what is happening now, while it runs), so
  // the answer starts at the top.
  const fold = useMemo(() => workFold(transcript), [transcript]);
  // The run view: its plan, its steps (the fold) and, once finished, what it did.
  const hasPlan = (transcript.plan?.length ?? 0) > 0;
  const summary = useMemo(() => runSummary(transcript), [transcript]);
  const waiting = live && onDecide ? pendingApproval(transcript) : null;
  // A command running now stays in view under the line, with its output and its own Stop.
  const runningCommand = useMemo(() => {
    if (!live || !fold) return null;
    for (let i = fold.answerIndex - 1; i >= 0; i--) {
      const block = transcript.blocks[i];
      if (block.kind !== 'step') continue;
      const s = transcript.steps[block.stepId];
      if (s && s.command && s.status === 'running') return s;
    }
    return null;
  }, [live, fold, transcript.blocks, transcript.steps]);

  // While running with nothing in flight and no text streaming, the model is
  // working on its next move; say so instead of showing a frozen screen.
  let activity: string | null = null;
  if (transcript.status === 'starting') activity = 'Starting agent…';
  else if (transcript.status === 'running' && transcript.checking) activity = 'Checking the answer against its sources…';
  else if (transcript.status === 'running' && !step && (!lastBlock || lastBlock.kind !== 'text')) {
    activity = transcript.thinking.trim() ? 'Thinking…' : transcript.blocks.length === 0 ? 'Reading your question…' : 'Working…';
  }

  // A built-in model on a processor starts and reads for seconds: how far it is.
  const wait = useChatWait(live, transcript.model);
  if (activity && !transcript.checking && wait) {
    activity = wait.kind === 'comparing' ? tr('settings.builtInModel.comparing') : `Reading ${wait.percent}%`;
  }

  return (
    <div className={cn('flex flex-col min-w-0', compact ? 'gap-2.5' : 'gap-3.5')}>
      {(fold || hasPlan || summary) && (
        <RunPanel
          line={fold ? fold.label : null}
          live={live}
          plan={transcript.plan}
          steps={fold ? (
            <>
              {transcript.blocks.slice(0, fold.answerIndex).map(block => {
                if (block.kind === 'step') {
                  const s = transcript.steps[block.stepId];
                  if (!s || s === runningCommand) return null;
                  return <StepLine key={block.stepId} step={s} steps={transcript.steps} onDecide={live ? onDecide : undefined} compact={compact} live={live} pendingApprovals={false} />;
                }
                if (block.kind === 'steer') {
                  return (
                    <p key={block.id} className="flex items-start gap-2 text-small text-shodh-text-secondary">
                      <CornerDownRight className="w-3.5 h-3.5 mt-0.5 shrink-0 text-shodh-accent-text" aria-hidden="true" />
                      <span className="min-w-0 break-words">
                        <span className="sr-only">You steered: </span>
                        {block.text}
                      </span>
                    </p>
                  );
                }
                if (block.kind === 'revision') return <RevisionRow key={block.id} block={block} compact live={live} />;
                return (
                  <TextBlock
                    key={block.id}
                    id={block.id}
                    text={block.text}
                    superseded={superseded.has(block.id)}
                    note={notes.has(block.id)}
                    afterAnswer={answerBlockIndex >= 0 && transcript.blocks.indexOf(block) > answerBlockIndex}
                    groundings={transcript.groundings}
                    answer={answer}
                    hits={hits}
                    activeCitation={activeCitation}
                    onOpenCitation={onOpenCitation}
                    onCiteInstead={superseded.has(block.id) || notes.has(block.id) ? undefined : citeInstead}
                    compact
                  />
                );
              })}
            </>
          ) : null}
          summary={summary}
          hits={hits}
          onOpenCitation={onOpenCitation}
          compact={compact}
        />
      )}
      {runningCommand && (
        <StepLine step={runningCommand} steps={transcript.steps} onDecide={onDecide} compact={compact} live pendingApprovals={false} />
      )}
      {!approvalsDocked && waiting?.approval && onDecide && (
        <ApprovalPrompt
          key={waiting.id}
          approval={waiting.approval}
          onDecide={(approved, forConversation, reviewToken) => onDecide(waiting.id, approved, forConversation, reviewToken)}
          compact={compact}
        />
      )}
      {transcript.blocks.map((block, index) => {
        if (fold && index < fold.answerIndex) {
          if (block.kind === 'text' && !excluded.has(block.id)) textSeen += 1;
          return null;
        }
        if (block.kind === 'step') {
          const s = transcript.steps[block.stepId];
          return s ? (
            <StepLine key={block.stepId} step={s} steps={transcript.steps} onDecide={live ? onDecide : undefined} compact={compact} live={live} pendingApprovals={!approvalsDocked} />
          ) : null;
        }
        if (block.kind === 'steer') {
          return (
            <p key={block.id} className={cn('ask-rise flex items-start gap-2 text-shodh-text-secondary', compact ? 'text-small' : 'text-body')}>
              <CornerDownRight className="w-3.5 h-3.5 mt-0.5 shrink-0 text-shodh-accent-text" aria-hidden="true" />
              <span className="min-w-0 break-words">
                <span className="sr-only">You steered: </span>
                {block.text}
              </span>
            </p>
          );
        }
        if (block.kind === 'revision') return <RevisionRow key={block.id} block={block} compact={compact} live={live} />;
        if (!excluded.has(block.id)) textSeen += 1;
        const isFinal = !excluded.has(block.id) && textSeen === textBlocks;
        return (
          <TextBlock
            key={block.id}
            id={block.id}
            text={block.text}
            superseded={superseded.has(block.id)}
            note={notes.has(block.id)}
            afterAnswer={answerBlockIndex >= 0 && index > answerBlockIndex}
            groundings={transcript.groundings}
            answer={answer}
            hits={hits}
            artifacts={!live && isFinal ? artifacts : undefined}
            activeCitation={activeCitation}
            onOpenCitation={onOpenCitation}
            onOpenArtifact={onOpenArtifact}
            onCiteInstead={superseded.has(block.id) || notes.has(block.id) ? undefined : citeInstead}
            compact={compact}
          />
        );
      })}

      {activity && <ActivityRow text={activity} compact={compact} />}

      <ReasoningPanel transcript={transcript} compact={compact} />

      {showsGroundingChip(transcript) && answer && <GroundingChip report={answer} hits={hits} onOpenCitation={onOpenCitation} onCiteInstead={citeInstead} compact={compact} />}

      {transcript.status === 'aborted' && (
        <p className="text-small text-shodh-text-muted">
          {transcript.error ?? (transcript.blocks.length === 0 ? 'You interrupted this before it started.' : 'Interrupted.')}
        </p>
      )}

      {transcript.status === 'error' && (transcript.errorCode === 'runtime_missing' || transcript.errorCode === 'runtime_invalid') && (
        <RuntimeCard
          reason={transcript.errorCode === 'runtime_missing' ? 'missing' : 'invalid'}
          message={transcript.error}
          onInstalled={onRuntimeInstalled}
          compact={compact}
        />
      )}

      {transcript.fallback && transcript.status !== 'error' && (
        <p className="m-0 text-caption text-shodh-text-muted">
          {`${answeredByLine(transcript.fallback, transcript.model)}${transcript.fallback.automatic ? ' (switched automatically)' : ''}.`}
        </p>
      )}

      {answerIncomplete(transcript) && (
        <p className="m-0 text-small text-shodh-text-muted">
          Incomplete: the answer above stopped when the model failed.
        </p>
      )}

      {transcript.status === 'error' && transcript.providerError && (
        <ProviderErrorCard
          error={transcript.providerError}
          runModel={transcript.model}
          message={transcript.error}
          fellBack={!!transcript.fallback}
          fellBackFrom={transcript.fallback?.from ?? null}
          streamed={outputStarted(transcript)}
          actions={providerActions}
          onOpenSettings={onOpenSettings}
          compact={compact}
        />
      )}

      {transcript.status === 'error' && !transcript.providerError && transcript.errorCode !== 'runtime_missing' && transcript.errorCode !== 'runtime_invalid' && (
        <div role="alert" className="flex flex-col gap-2">
          <p className="text-small leading-relaxed text-shodh-error break-words">
            {`The answer could not be completed: ${transcript.error ?? 'unknown error'}`}
          </p>
          {transcript.errorCode === 'model_config' && (
            <div>
              <button
                type="button"
                onClick={onOpenSettings}
                className={cn(
                  'inline-flex items-center gap-2 h-8 px-3 rounded-lg bg-shodh-raised-2 text-small text-shodh-text hover:bg-shodh-pressed transition-colors duration-micro',
                  FOCUS_RING,
                )}
              >
                <Settings2 className="w-3.5 h-3.5" aria-hidden="true" />
                Open model settings
              </button>
            </div>
          )}
        </div>
      )}
    </div>
  );
}

interface TextBlockProps {
  id: string;
  text: string;
  /** Replaced by a revised answer: shown collapsed as an earlier draft. */
  superseded: boolean;
  /** A working note that led into tool calls ("I'll search the contracts"): shown as a note. */
  note: boolean;
  /** A replaced block after the answer: a follow-up reply that kept the answer. */
  afterAnswer: boolean;
  groundings: readonly GroundingReport[];
  /** The report that describes the answer. */
  answer: GroundingReport | null;
  hits: readonly SearchHit[];
  artifacts?: any[];
  activeCitation: number | null;
  onOpenCitation: (hit: SearchHit, trigger: HTMLElement) => void;
  onOpenArtifact?: (artifactId: string) => void;
  /** Only for the answer's own text, never for an earlier draft. */
  onCiteInstead?: CiteInstead;
  compact: boolean;
}

/** One text block: the answer with its claim flags, or a collapsed earlier draft. */
function TextBlock({
  id,
  text,
  superseded,
  note,
  afterAnswer,
  groundings,
  answer,
  hits,
  artifacts,
  activeCitation,
  onOpenCitation,
  onOpenArtifact,
  onCiteInstead,
  compact,
}: TextBlockProps) {
  const report = superseded ? reportFor(groundings, id) : answer;
  const claims = useMemo(() => checksForMessage(report, id), [report, id]);
  const body = (
    <MessageContentRenderer
      compact={compact || superseded || note}
      wide={!(compact || superseded || note)}
      content={text}
      hits={hits}
      artifacts={artifacts}
      activeCitation={activeCitation}
      onOpenCitation={onOpenCitation}
      onOpenArtifact={onOpenArtifact}
      claims={claims}
      onCiteInstead={superseded ? undefined : onCiteInstead}
      flagUnknownCitations
    />
  );
  if (!superseded && note) return <div className="text-shodh-text-secondary" data-note="working">{body}</div>;
  if (!superseded) return <div>{body}</div>;
  return (
    <details className="group/draft">
      <summary
        className={cn(
          'list-none [&::-webkit-details-marker]:hidden w-fit inline-flex items-center gap-1.5 rounded-md cursor-pointer select-none text-shodh-text-muted hover:text-shodh-text transition-colors duration-micro text-caption',
          FOCUS_RING,
        )}
      >
        <ChevronRight className="w-3.5 h-3.5 transition-transform duration-micro group-open/draft:rotate-90 motion-reduce:transition-none" aria-hidden="true" />
        {afterAnswer ? 'Follow-up reply; the answer above was kept' : 'Earlier draft, replaced after the grounding check'}
      </summary>
      <div className="mt-2 ps-3 border-s border-shodh-border-subtle opacity-80">{body}</div>
    </details>
  );
}

export default Transcript;
