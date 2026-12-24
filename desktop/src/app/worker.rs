//! The headless workers in the devices view: what each reports, and the
//! orders of the owner.

use super::*;

/// The kinds of work, as an order names them, and in words.
const KINDS: [(&str, &str, &str); 3] =
    [("previews", "work-previews", "Previews of pictures and documents"), ("video", "work-video", "Copies and scrub sheets of videos"), ("index", "work-index", "The search index")];

/// A device that only derives takes orders. One that adds files works for
/// its own uploads.
pub(super) fn is_worker(d: &Value) -> bool {
    let has = |c: &str| text(d, "capabilities").split(',').any(|x| x.trim() == c);
    text(d, "state") == "current" && has("derive") && !has("contribute") && !has("manage")
}

impl Drive {
    /// Reads the devices again while a worker is among them.
    pub(super) fn watch_workers(&mut self, cx: &mut Context<Self>) {
        if !self.devices.iter().any(is_worker) {
            return;
        }
        self.read(Reading::Devices, json!({"op": "devices"}), cx, |this, r, cx| {
            if let Some(list) = r.ok().and_then(|v| v["devices"].as_array().cloned()).filter(|l| *l != this.devices) {
                this.devices = list;
                cx.notify();
            }
        });
    }

    /// The lines of one worker below its name.
    pub(super) fn worker_lines(&self, t: Theme, i: usize, d: &Value, cx: &mut Context<Self>) -> El {
        let w = &d["worker"];
        let id = text(d, "device").to_string();
        let label = devices::name_of(d);
        let mode = w["order"]["mode"].as_str().unwrap_or("run").to_string();
        let mut words: Vec<String> = w["words"].as_array().into_iter().flatten().filter_map(|x| x.as_str()).map(str::to_string).collect();
        match w["report"]["at"].as_i64() {
            Some(at) => words.push(format!("Reported {}.", ui::when(at))),
            None => words.push("It has not reported yet.".into()),
        }
        let words = words.join(" ");
        let run = format!("worker-{id}");
        let free = self.online && !self.runs(&run);
        let order = |name: &'static str, label: &'static str, mode: &'static str, done: &'static str, cx: &mut Context<Self>| {
            let (run, id) = (run.clone(), id.clone());
            ui::unless(button(t, (name, i), label, Kind::Plain, free, cx.listener(move |this, _, _, cx| {
                this.change(run.clone(), json!({"op": "worker-order", "device": id, "change": {"mode": mode}}), done, cx)
            })), self.online, AWAY).into_any_element()
        };
        let mut buttons = Vec::new();
        if mode != "run" {
            buttons.push(order("worker-run", "Let it work", "run", "The worker goes on when it sees the order.", cx));
        }
        if mode != "drain" {
            buttons.push(order("worker-drain", "Drain", "drain", "The worker ends its job and takes no other.", cx));
        }
        if mode != "pause" {
            buttons.push(order("worker-pause", "Pause", "pause", "The worker stops when it sees the order.", cx));
        }
        let limits = w["order"].clone();
        buttons.push(ui::unless(button(t, ("worker-limits", i), "Limits", Kind::Plain, free, cx.listener(move |this, _, _, cx| this.ask_worker_limits(&id, &label, &limits, cx))), self.online, AWAY).into_any_element());
        div().pl(em(12.)).pb(em(10.)).flex().flex_col().gap(em(6.))
            .child(map::spot(div().id(("worker-words", i)), ("worker-words", i), words.clone()).role(Role::Label).aria_label(words.clone()).text_color(t.text_2).child(words))
            .child(row().children(buttons)).into_any_element()
    }

    fn ask_worker_limits(&mut self, device: &str, label: &str, now: &Value, cx: &mut Context<Self>) {
        let of = |k: &str| now[k].as_u64().filter(|n| *n > 0).map(|n| n.to_string()).unwrap_or_default();
        let hours = now["hours"].as_str().filter(|h| *h != "always").unwrap_or_default().to_string();
        for (f, v) in [(&self.fields.work_cores, of("cores")), (&self.fields.work_memory, of("memoryMiB")), (&self.fields.work_disk, of("diskMiB")), (&self.fields.work_hours, hours)] {
            f.update(cx, |f, cx| f.set(&v, None, cx));
        }
        let kinds = KINDS.map(|(k, ..)| now["kinds"].as_array().is_none_or(|l| l.iter().any(|x| x == k)));
        self.dialogs.show(Modal::WorkerLimits { device: device.into(), label: label.into(), kinds });
        cx.notify();
    }

    pub(super) fn worker_limits_dialog(&self, t: Theme, label: &str, kinds: [bool; 3], cx: &mut Context<Self>) -> (String, Vec<El>) {
        let mut body: Vec<El> = KINDS.iter().enumerate().map(|(i, (_, id, words))| {
            ui::check(t, id, *words, kinds[i], cx.listener(move |this, _, _, cx| {
                if let Some(dialogs::Open { modal: Modal::WorkerLimits { kinds, .. }, error, .. }) = this.dialogs.open_mut() {
                    kinds[i] = !kinds[i];
                    error.clear();
                }
                cx.notify();
            })).into_any_element()
        }).collect();
        body.extend([
            self.field(t, "Most processor cores", &self.fields.work_cores),
            self.field(t, "Most memory of a decoder, in MiB", &self.fields.work_memory),
            self.field(t, "Most disk of a job, in MiB", &self.fields.work_disk),
            self.field(t, "Hours when it takes jobs, such as 22:00-06:00 in its own time", &self.fields.work_hours),
            div().text_color(t.text_2).child("An empty field is no limit.").into_any_element(),
        ]);
        (format!("Limits of {label}"), body)
    }

    pub(super) fn set_worker_limits(&mut self, cx: &mut Context<Self>) {
        let Some(Modal::WorkerLimits { device, kinds, .. }) = self.dialogs.open().map(|o| &o.modal) else { return };
        let (device, kinds) = (device.clone(), *kinds);
        let chosen: Vec<&str> = KINDS.iter().zip(kinds).filter(|(_, on)| *on).map(|(k, _)| k.0).collect();
        if chosen.is_empty() {
            return self.dialog_error("Choose some work, or pause the worker.", cx);
        }
        let mut change = json!({"kinds": chosen});
        for (f, name) in [(self.fields.work_cores.clone(), "cores"), (self.fields.work_memory.clone(), "memoryMiB"), (self.fields.work_disk.clone(), "diskMiB")] {
            let words = f.read(cx).text().trim().to_string();
            match words.parse::<u64>() {
                _ if words.is_empty() => change[name] = json!(0),
                Ok(n) => change[name] = json!(n),
                Err(_) => return self.dialog_error(&format!("{words} is not a whole number."), cx),
            }
        }
        let hours = self.fields.work_hours.read(cx).text().trim().to_string();
        change["hours"] = json!(if hours.is_empty() { "always".to_string() } else { hours });
        self.change_in(json!({"op": "worker-order", "device": device, "change": change}), "The worker keeps to these limits when it sees the order.", cx);
    }
}
