import { useState } from "react";
import { ArrowUp, Box, Crosshair, Download, MessageSquare, Plus, X } from "lucide-react";
import { priorityLabel, statusLabel, useI18n } from "../i18n";
import type { IssueTicket } from "../types";
import { Dropdown, Field, Segmented } from "./ui";

interface Props {
  issues: IssueTicket[];
  selectedKeys: string[];
  exportBcfUrl: string;
  composerOpen: boolean;
  onComposerOpenChange: (open: boolean) => void;
  onFocusTicket: (ticket: IssueTicket) => void;
  onCreateTicket: (payload: {
    title: string;
    description: string;
    priority: string;
    author: string;
  }) => Promise<void>;
  onUpdateStatus: (issueId: string, status: string) => Promise<void>;
  onAddComment: (issueId: string, body: string, author: string) => Promise<void>;
}

export function TicketsPanel({
  issues,
  selectedKeys,
  exportBcfUrl,
  composerOpen,
  onComposerOpenChange,
  onFocusTicket,
  onCreateTicket,
  onUpdateStatus,
  onAddComment,
}: Props) {
  const { t, tn } = useI18n();
  const [filter, setFilter] = useState<"all" | "open" | "resolved">("all");
  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [title, setTitle] = useState("");
  const [desc, setDesc] = useState("");
  const [priority, setPriority] = useState("medium");
  const [author, setAuthor] = useState(() => localStorage.getItem("bimmux_author") || "");
  const [commentText, setCommentText] = useState("");
  const [busy, setBusy] = useState(false);

  const visible = issues.filter((i) => {
    if (filter === "open") return i.status !== "resolved";
    if (filter === "resolved") return i.status === "resolved";
    return true;
  });

  const handleCreate = async () => {
    if (!title.trim()) return;
    if (author.trim()) localStorage.setItem("bimmux_author", author.trim());
    setBusy(true);
    try {
      await onCreateTicket({
        title: title.trim(),
        description: desc.trim(),
        priority,
        author: author.trim(),
      });
      setTitle("");
      setDesc("");
      onComposerOpenChange(false);
    } finally {
      setBusy(false);
    }
  };

  const handleComment = async (issueId: string) => {
    if (!commentText.trim()) return;
    if (author.trim()) localStorage.setItem("bimmux_author", author.trim());
    setBusy(true);
    try {
      await onAddComment(issueId, commentText.trim(), author.trim());
      setCommentText("");
    } finally {
      setBusy(false);
    }
  };

  const openCount = issues.filter((i) => i.status !== "resolved").length;

  return (
    <div className="panel-body">
      <div className="toolbar">
        <Segmented
          label={t("t.filter")}
          value={filter}
          onChange={setFilter}
          options={[
            { id: "all", label: t("t.all") },
            { id: "open", label: t("t.open"), count: openCount },
            { id: "resolved", label: t("t.resolved") },
          ]}
        />
        <div className="toolbar-end">
          <a href={exportBcfUrl} className="btn quiet" title={t("t.bcfHint")}>
            <Download size={14} />
            <span>BCF</span>
          </a>
          <button
            type="button"
            className={`icon-btn ${composerOpen ? "active" : ""}`}
            aria-expanded={composerOpen}
            aria-label={composerOpen ? t("common.cancel") : t("t.new")}
            title={composerOpen ? t("common.cancel") : t("t.newHint")}
            onClick={() => onComposerOpenChange(!composerOpen)}
          >
            {composerOpen ? <X size={15} /> : <Plus size={15} />}
          </button>
        </div>
      </div>

      {composerOpen ? (
        <section className="card form-card">
          <div className="card-head">
            <h2>{t("t.newTitle")}</h2>
            <span className="muted">
              {selectedKeys.length > 0
                ? t("t.withElements", { elements: tn("element", selectedKeys.length) })
                : t("t.cameraOnly")}
            </span>
          </div>
          <Field label={t("t.title")}>
            <input
              className="input"
              autoFocus
              placeholder={t("t.titlePh")}
              value={title}
              onChange={(e) => setTitle(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") handleCreate();
              }}
            />
          </Field>
          <Field label={t("t.notes")}>
            <textarea
              className="input"
              rows={3}
              value={desc}
              onChange={(e) => setDesc(e.target.value)}
            />
          </Field>
          <div className="form-grid-2">
            <Field label={t("t.priority")}>
              <Dropdown
                variant="field"
                label={t("t.priority")}
                value={priority}
                options={["low", "medium", "high", "critical"].map((id) => ({
                  id,
                  label: priorityLabel(id),
                }))}
                onChange={setPriority}
              />
            </Field>
            <Field label={t("t.author")}>
              <input
                className="input"
                placeholder={t("t.optional")}
                value={author}
                onChange={(e) => setAuthor(e.target.value)}
              />
            </Field>
          </div>
          <div className="card-foot">
            <span className="muted">{t("t.saved")}</span>
            <button
              type="button"
              className="btn solid"
              disabled={busy || !title.trim()}
              onClick={handleCreate}
            >
              {t("t.create")}
            </button>
          </div>
        </section>
      ) : null}

      {visible.length === 0 ? (
        <p className="empty">
          {issues.length === 0
            ? t("t.emptyAll")
            : filter === "open"
            ? t("t.emptyOpen")
            : t("t.emptyResolved")}
        </p>
      ) : (
        <div className="ticket-list">
          {visible.map((ticket) => {
            const isExp = expandedId === ticket.id;
            return (
              <article
                key={ticket.id}
                className={`ticket-card card status-${ticket.status} ${isExp ? "open" : ""}`}
              >
                <div
                  className="ticket-head"
                  role="button"
                  tabIndex={0}
                  aria-expanded={isExp}
                  onClick={() => {
                    onFocusTicket(ticket);
                    setCommentText("");
                    setExpandedId(isExp ? null : ticket.id);
                  }}
                  onKeyDown={(e) => {
                    if (e.target !== e.currentTarget || (e.key !== "Enter" && e.key !== " ")) return;
                    e.preventDefault();
                    e.currentTarget.click();
                  }}
                >
                  <span className={`dot prio-${ticket.priority}`} title={t("t.prioTitle", { priority: priorityLabel(ticket.priority) })} />
                  <div className="ticket-title-wrap">
                    <div className="ticket-title">{ticket.title}</div>
                    <div className="ticket-meta">
                      <span className="num">{ticket.id}</span>
                      {ticket.status !== "open" ? <span>{statusLabel(ticket.status).toLowerCase()}</span> : null}
                      {ticket.element_keys.length > 0 ? (
                        <span className="meta-stat num" title={tn("element", ticket.element_keys.length)}>
                          <Box size={11} />
                          <span>{ticket.element_keys.length}</span>
                        </span>
                      ) : null}
                      {ticket.comments.length > 0 ? (
                        <span className="meta-stat num" title={tn("comment", ticket.comments.length)}>
                          <MessageSquare size={11} />
                          <span>{ticket.comments.length}</span>
                        </span>
                      ) : null}
                    </div>
                  </div>
                  <button
                    type="button"
                    className="icon-btn sm reveal"
                    title={t("t.fly")}
                    aria-label={t("t.flyNamed", { name: ticket.title })}
                    onClick={(e) => {
                      e.stopPropagation();
                      onFocusTicket(ticket);
                    }}
                  >
                    <Crosshair size={14} />
                  </button>
                </div>

                {isExp ? (
                  <div className="ticket-detail">
                    {ticket.description ? <p className="ticket-desc">{ticket.description}</p> : null}
                    {ticket.element_keys.length > 0 ? (
                      <div className="key-chips">
                        {ticket.element_keys.slice(0, 6).map((k) => (
                          <span key={k} className="key-chip mono" title={k}>
                            {k}
                          </span>
                        ))}
                        {ticket.element_keys.length > 6 ? (
                          <span className="key-chip num">+{ticket.element_keys.length - 6}</span>
                        ) : null}
                      </div>
                    ) : null}

                    <Segmented
                      label={t("t.status")}
                      value={ticket.status}
                      onChange={(st) => onUpdateStatus(ticket.id, st)}
                      options={["open", "in_progress", "resolved"].map((id) => ({
                        id,
                        label: statusLabel(id),
                      }))}
                    />

                    {ticket.comments.length > 0 ? (
                      <div className="comments">
                        {ticket.comments.map((c) => (
                          <div key={c.id} className="comment">
                            <span className="comment-author">{c.author || t("t.anonymous")}</span>
                            <span className="comment-body">{c.body}</span>
                          </div>
                        ))}
                      </div>
                    ) : null}

                    <div className="comment-box">
                      <input
                        className="input"
                        aria-label={t("t.comment")}
                        placeholder={t("t.commentPh")}
                        value={commentText}
                        onChange={(e) => setCommentText(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter") handleComment(ticket.id);
                        }}
                      />
                      <button
                        type="button"
                        className="icon-btn sm"
                        title={t("t.send")}
                        aria-label={t("t.send")}
                        disabled={busy || !commentText.trim()}
                        onClick={() => handleComment(ticket.id)}
                      >
                        <ArrowUp size={14} />
                      </button>
                    </div>
                  </div>
                ) : null}
              </article>
            );
          })}
        </div>
      )}
    </div>
  );
}
