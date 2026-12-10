import { useEffect, useRef, useState } from "react";
import { backend } from "@/lib/backend";
import { useMessages, useSettings } from "@/state/hooks";
import { useApp } from "@/state/store";
import { Button } from "../ui/controls";
import { Section } from "./parts";
import "./BugReport.css";

export function BugReport() {
  const { language } = useSettings();
  const info = useApp((state) => state.info);
  const text = useMessages().bugReport;
  const [expanded, setExpanded] = useState(false);
  const [title, setTitle] = useState("");
  const [description, setDescription] = useState("");
  const [steps, setSteps] = useState("");
  const [status, setStatus] = useState("");
  const [busy, setBusy] = useState(false);
  const requested = useApp((state) => state.bugReportRequested);
  const titleRef = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (!requested) return;
    setExpanded(true);
  }, [requested]);
  useEffect(() => {
    if (!requested || !expanded) return;
    titleRef.current?.scrollIntoView?.({ block: "center" });
    titleRef.current?.focus({ preventScroll: true });
    useApp.setState({ bugReportRequested: false });
  }, [requested, expanded]);
  const body = `## ${text.reportDescription}\n${description.trim()}\n\n## ${text.steps}\n${steps.trim()}\n\n## ${text.appInformation}\n- ${text.version}: ${info?.version ?? text.unknown}\n- ${text.platform}: ${info?.platform ?? text.unknown}\n- ${text.language}: ${language}`;
  const url = new URL("https://github.com/buidangminh23/quota-control/issues/new");
  url.searchParams.set("title", title.trim());
  url.searchParams.set("body", body);
  const long = url.href.length > 7500;
  if (long) url.searchParams.delete("body");
  const run = async (action: () => Promise<void>, success: string) => {
    setBusy(true);
    setStatus("");
    try { await action(); setStatus(success); }
    catch { setStatus(text.failed); }
    finally { setBusy(false); }
  };
  return (
    <Section title={text.heading}>
      <div className="uc-bug-report">
        <Button onClick={() => setExpanded(!expanded)}>{expanded ? text.cancel : text.open}</Button>
        {expanded ? <>
          <p>{text.privacy}</p>
          <label>{text.title}<input ref={titleRef} maxLength={120} value={title} onChange={(event) => setTitle(event.target.value)} /></label>
          <label>{text.description}<textarea rows={4} maxLength={4000} value={description} onChange={(event) => setDescription(event.target.value)} /></label>
          <label>{text.steps}<textarea rows={3} maxLength={4000} value={steps} onChange={(event) => setSteps(event.target.value)} /></label>
          <details><summary>{text.preview}</summary><pre>{body}</pre></details>
          {long ? <p>{text.long}</p> : null}
          <Button disabled={busy || !description.trim()} onClick={() => void run(() => backend().copyText(`${title.trim()}\n\n${body}`), text.copied)}>{text.copy}</Button>
          <Button disabled={busy || !title.trim() || !description.trim()} onClick={() => void run(() => backend().openUrl(url.href), long ? text.long : text.opened)}>{text.submit}</Button>
          <a href="https://github.com/buidangminh23/quota-control/issues" onClick={(event) => { event.preventDefault(); void run(() => backend().openUrl("https://github.com/buidangminh23/quota-control/issues"), ""); }}>{text.link}</a>
          <p role="status">{status}</p>
        </> : null}
      </div>
    </Section>
  );
}
