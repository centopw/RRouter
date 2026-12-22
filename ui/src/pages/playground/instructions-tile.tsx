import { useState } from "react";
import {
  Badge, Button, ErrorNote, Field, Input, Modal, Select, Textarea,
} from "../../components/ui";
import { Tile } from "../../components/molecules/Tile";
import type { Template, TemplateVersion } from "../../lib/api";
import { ago, when } from "../../lib/format";
import { useCreateTemplate, useTemplateVersions, useTemplates } from "../../lib/queries";

export function InstructionsTile({ value, onChange, activeTemplateId, onActiveTemplateIdChange }: {
  value: string;
  onChange: (value: string) => void;
  activeTemplateId: string | null;
  onActiveTemplateIdChange: (id: string | null) => void;
}) {
  const templates = useTemplates();
  const createTemplate = useCreateTemplate();
  const [saveTemplateOpen, setSaveTemplateOpen] = useState(false);
  const [saveTemplateName, setSaveTemplateName] = useState("");
  const [historyOpen, setHistoryOpen] = useState(false);
  const [historyTemplateId, setHistoryTemplateId] = useState<string | null>(null);
  const templateList = templates.data ?? [];

  return (
    <Tile title="Instructions" aside="Optional" className="shrink-0">
      <Textarea
        id="playground-system-prompt"
        value={value}
        onChange={onChange}
        rows={3}
        size="lg"
        ariaLabel="System prompt"
        placeholder="How the model should behave, sent before the conversation."
      />
      {templates.isError ? (
        <p className="mt-2 text-small text-muted">Templates could not be loaded.</p>
      ) : templateList.length > 0 ? (
        <Select
          value=""
          onChange={(id) => {
            const row = templateList.find((template) => template.id === id);
            if (!row) return;
            onChange(row.body);
            onActiveTemplateIdChange(row.id);
          }}
          ariaLabel="Use a saved template"
          className="mt-2 w-full"
        >
          <option value="">Use a template</option>
          {templateList.map((template) => (
            <option key={template.id} value={template.id}>{template.name}</option>
          ))}
        </Select>
      ) : null}
      {value.trim() !== "" || templateList.length > 0 ? (
        <div className="mt-2 flex flex-wrap gap-2">
          {value.trim() !== "" ? (
            <Button
              size="sm"
              variant="secondary"
              onClick={() => {
                createTemplate.reset();
                setSaveTemplateOpen(true);
              }}
            >
              Save as template
            </Button>
          ) : null}
          {templateList.length > 0 ? (
            <Button
              size="sm"
              onClick={() => {
                setHistoryTemplateId(activeTemplateId ?? templateList[0]?.id ?? null);
                setHistoryOpen(true);
              }}
            >
              Version history
            </Button>
          ) : null}
        </div>
      ) : null}

      {saveTemplateOpen ? (
        <Modal
          title="Save as template"
          variant="dialog"
          width="sm"
          open
          onClose={() => setSaveTemplateOpen(false)}
          footer={
            <>
              <Button onClick={() => setSaveTemplateOpen(false)}>Cancel</Button>
              <Button
                variant="primary"
                disabled={saveTemplateName.trim() === "" || createTemplate.isPending}
                onClick={() =>
                  createTemplate.mutate(
                    { name: saveTemplateName.trim(), body: value },
                    {
                      onSuccess: (created) => {
                        onActiveTemplateIdChange(created.id);
                        setSaveTemplateOpen(false);
                        setSaveTemplateName("");
                      },
                    },
                  )
                }
              >
                {createTemplate.isPending ? "Saving…" : "Save template"}
              </Button>
            </>
          }
        >
          <div className="space-y-3">
            <Field label="Name" hint="unique; shown in the Templates page and the picker">
              <Input
                value={saveTemplateName}
                onChange={setSaveTemplateName}
                placeholder="support-reply"
                ariaLabel="template name"
              />
            </Field>
            <p className="max-h-24 overflow-hidden whitespace-pre-wrap break-words font-mono text-caption leading-relaxed text-faint">
              {value}
            </p>
            {createTemplate.isError ? <ErrorNote error={createTemplate.error} /> : null}
          </div>
        </Modal>
      ) : null}

      {historyOpen ? (
        <RevisionHistoryDrawer
          templates={templateList}
          selectedId={historyTemplateId}
          onSelectTemplate={setHistoryTemplateId}
          onClose={() => setHistoryOpen(false)}
          onRestore={(template, version) => {
            onChange(version.body);
            onActiveTemplateIdChange(template.id);
            setHistoryOpen(false);
          }}
        />
      ) : null}
    </Tile>
  );
}

function RevisionHistoryDrawer({
  templates,
  selectedId,
  onSelectTemplate,
  onClose,
  onRestore,
}: {
  templates: Template[];
  selectedId: string | null;
  onSelectTemplate: (id: string) => void;
  onClose: () => void;
  onRestore: (template: Template, version: TemplateVersion) => void;
}) {
  const active = templates.find((item) => item.id === selectedId) ?? templates[0] ?? null;
  const versions = useTemplateVersions(active?.id ?? null);

  return (
    <Modal
      open
      variant="drawer"
      width="md"
      title={active ? `History — ${active.name}` : "Revision history"}
      description="Newest first. Restoring copies that revision into the Playground system prompt."
      onClose={onClose}
      footer={<Button onClick={onClose}>Close</Button>}
    >
      <div className="space-y-4">
        {templates.length > 1 && active ? (
          <Field label="Template">
            <Select
              value={active.id}
              onChange={onSelectTemplate}
              ariaLabel="template for revision history"
            >
              {templates.map((template) => (
                <option key={template.id} value={template.id}>
                  {template.name}
                </option>
              ))}
            </Select>
          </Field>
        ) : null}

        {versions.isError ? (
          <ErrorNote error={versions.error} onRetry={() => void versions.refetch()} />
        ) : null}

        {!versions.data ? (
          <p className="py-6 text-center text-body text-faint">
            {versions.isLoading ? "Loading revisions…" : "—"}
          </p>
        ) : versions.data.length === 0 ? (
          <p className="py-6 text-center text-body text-faint">No revisions recorded.</p>
        ) : (
          <ol className="space-y-2">
            {versions.data.map((version) => (
              <li
                key={version.version}
                className="rounded-xl bg-surface-2 px-3 py-2.5"
              >
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="flex items-center gap-2">
                    <Badge tone={active && version.version === active.version ? "pos" : "neutral"}>
                      <span className="font-mono tnum">v{version.version}</span>
                    </Badge>
                    <span className="text-caption text-faint tnum" title={when(version.created_at)}>
                      {when(version.created_at)} · {ago(version.created_at)}
                    </span>
                    {active && version.version === active.version ? (
                      <span className="text-caption text-faint">current</span>
                    ) : null}
                  </span>
                  {active ? (
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() => onRestore(active, version)}
                    >
                      Restore
                    </Button>
                  ) : null}
                </div>
                <p className="mt-1.5 max-h-28 overflow-hidden whitespace-pre-wrap break-words font-mono text-caption leading-relaxed text-muted">
                  {version.body}
                </p>
              </li>
            ))}
          </ol>
        )}
      </div>
    </Modal>
  );
}
