//! Every fixed string the bot sends, in English and Brazilian Portuguese. Adding a key without
//! both translations does not compile.

use jiff::civil::{Date, Weekday};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    En,
    Pt,
}

impl Lang {
    pub fn parse(s: &str) -> Self {
        if s.to_ascii_lowercase().starts_with("pt") {
            Lang::Pt
        } else {
            Lang::En
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Pt => "pt",
        }
    }

    /// Language name as told to the model.
    pub fn name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Pt => "Brazilian Portuguese",
        }
    }
}

macro_rules! messages {
    ($($key:ident => $en:literal, $pt:literal;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Msg { $($key),* }

        impl Msg {
            pub const ALL: &[Msg] = &[$(Msg::$key),*];

            pub fn get(self, lang: Lang) -> &'static str {
                match (self, lang) {
                    $((Msg::$key, Lang::En) => $en, (Msg::$key, Lang::Pt) => $pt,)*
                }
            }
        }
    };
}

messages! {
    // Onboarding
    ChooseLanguage => "Hi! I'm your secretary. First, which language?", "Oi! Sou sua secretária. Primeiro, qual idioma?";
    ConnectGoogle => "Step 1: connect your Google account. I keep your schedule in Google Calendar and Google Tasks.\n\nThe link works for 10 minutes.", "Passo 1: conecte sua conta Google. Guardo sua agenda no Google Agenda e no Google Tarefas.\n\nO link vale por 10 minutos.";
    ConnectGoogleButton => "Connect Google", "Conectar Google";
    GoogleConnected => "Google connected ✔", "Google conectado ✔";
    GoogleFailed => "Google sign-in failed: {error}\nSend /connect to try again.", "O login do Google falhou: {error}\nEnvie /connect para tentar de novo.";
    GoogleMissingScope => "both calendar and tasks access must be allowed", "é preciso permitir o acesso à agenda e às tarefas";
    GoogleRevoked => "I lost access to your Google account. Send /connect to sign in again.", "Perdi o acesso à sua conta Google. Envie /connect para entrar de novo.";
    ChooseCalendars => "Step 2: which calendars should I use? I read the ticked ones and can add things to those you can edit. Tap to toggle, then Done.", "Passo 2: quais agendas devo usar? Leio as marcadas e posso adicionar coisas nas que você pode editar. Toque para marcar e depois em Pronto.";
    Done => "Done", "Pronto";
    OfferCalendars => "Step 3: want separate calendars for {names}? You can also send your own names, separated by commas.", "Passo 3: quer agendas separadas para {names}? Você também pode enviar seus próprios nomes, separados por vírgula.";
    CreateThese => "Create these", "Criar estas";
    NoThanks => "No, keep mine", "Não, usar as minhas";
    StarterCalendars => "Personal, Work, Health, Home", "Pessoal, Trabalho, Saúde, Casa";
    CalendarsCreated => "Calendars ready: {names}", "Agendas prontas: {names}";
    MainCalendar => "Main", "Principal";
    ReadOnly => "read-only", "somente leitura";
    KeepOneCalendar => "I need at least one calendar I can add things to, so that one stays ticked.", "Preciso de pelo menos uma agenda onde eu possa adicionar coisas, então essa continua marcada.";
    ConnectClaudeOwner => "Step 4: connect Claude. On your computer run\n<code>claude setup-token</code>\nsign in, and paste the token here (it starts with sk-ant-oat). I delete your message right away and store the token encrypted.", "Passo 4: conecte o Claude. No seu computador rode\n<code>claude setup-token</code>\nfaça login e cole o token aqui (começa com sk-ant-oat). Apago sua mensagem na hora e guardo o token criptografado.";
    ConnectClaudeOther => "Step 4: connect Claude. Create an API key in the Anthropic Console and paste it here (it starts with sk-ant-api). I delete your message right away and store the key encrypted.", "Passo 4: conecte o Claude. Crie uma chave de API no Console da Anthropic e cole aqui (começa com sk-ant-api). Apago sua mensagem na hora e guardo a chave criptografada.";
    TokenChecking => "Checking the token…", "Verificando o token…";
    TokenOk => "Claude connected ✔", "Claude conectado ✔";
    TokenBad => "Claude rejected that token: {error}\nPlease paste a new one.", "O Claude recusou esse token: {error}\nCole um novo, por favor.";
    TokenNotAllowed => "Only the server owner may connect a Claude subscription. Please paste an Anthropic API key (sk-ant-api…).", "Só o dono do servidor pode conectar uma assinatura do Claude. Cole uma chave de API da Anthropic (sk-ant-api…).";
    DeleteFailed => "I couldn't delete your message. Please delete it yourself.", "Não consegui apagar sua mensagem. Apague você mesmo, por favor.";
    Ready => "All set. Timezone: {timezone}. Morning briefing at {briefing}, weekly review on Sunday evening.\n\nJust talk to me, e.g. “Bob invited me over on Friday”. See /help and /settings.", "Tudo pronto. Fuso horário: {timezone}. Resumo da manhã às {briefing}, revisão semanal no domingo à noite.\n\nÉ só falar comigo, por exemplo: “O Bob me chamou para ir lá na sexta”. Veja /help e /settings.";
    FinishSetup => "Let's finish setting up first.", "Vamos terminar a configuração primeiro.";

    Help => "Talk to me normally, send voice notes, forward messages, photos or files.\n\n/today – today\n/week – next 7 days\n/tasks – open tasks\n/someday – things without a date\n/waiting – what you're waiting for\n/notes [search] – notes\n/lists – lists\n/undo – undo my last change\n/mute 2h – pause nudges (/mute off)\n/settings – preferences\n/connect – reconnect Google or Claude\n/alarm – loud alarms on your phone\n/status – connection status\n/export – download notes and lists", "Fale comigo normalmente, mande áudios, encaminhe mensagens, fotos ou arquivos.\n\n/today – hoje\n/week – próximos 7 dias\n/tasks – tarefas abertas\n/someday – coisas sem data\n/waiting – o que você está esperando\n/notes [busca] – notas\n/lists – listas\n/undo – desfazer minha última mudança\n/mute 2h – pausar avisos (/mute off)\n/settings – preferências\n/connect – reconectar Google ou Claude\n/alarm – alarmes altos no celular\n/status – situação das conexões\n/export – baixar notas e listas";
    CmdToday => "Today", "Hoje";
    CmdWeek => "Next 7 days", "Próximos 7 dias";
    CmdTasks => "Open tasks", "Tarefas abertas";
    CmdSomeday => "Things without a date", "Coisas sem data";
    CmdWaiting => "Waiting for", "Aguardando";
    CmdNotes => "Search notes", "Buscar notas";
    CmdLists => "Lists", "Listas";
    CmdUndo => "Undo my last change", "Desfazer a última mudança";
    CmdMute => "Pause nudges, e.g. /mute 2h", "Pausar avisos, ex.: /mute 2h";
    CmdSettings => "Preferences", "Preferências";
    CmdConnect => "Reconnect accounts", "Reconectar contas";
    CmdStatus => "Connection status", "Situação das conexões";
    CmdExport => "Download notes and lists", "Baixar notas e listas";
    CmdAlarm => "Loud alarms on your phone", "Alarmes altos no celular";
    AlarmUnavailable => "Phone alarms aren't set up on this server. Whoever runs it needs to add PUSHOVER_TOKEN (see docs/setup.md).", "Os alarmes no celular não estão configurados neste servidor. Quem o administra precisa definir PUSHOVER_TOKEN (veja docs/setup.md).";
    AlarmSetup => "To ring your phone I use the Pushover app:\n1. Install Pushover (pushover.net) and sign in.\n2. Copy your User Key, shown on the app's settings screen or on pushover.net.\n3. Send it to me here. I'll delete the message.", "Para tocar o seu celular eu uso o app Pushover:\n1. Instale o Pushover (pushover.net) e entre na sua conta.\n2. Copie sua User Key, mostrada nas configurações do app ou em pushover.net.\n3. Envie aqui. Eu apago a mensagem.";
    AlarmConnected => "Alarms are connected. I'm ringing a test now: acknowledge it in Pushover to stop it.\n\nIf it was quiet, allow Pushover's emergency alerts to override silent mode and Do Not Disturb, in the app's settings and your phone's.", "Alarmes conectados. Vou tocar um teste agora: confirme no Pushover para parar.\n\nSe não fez barulho, permita que os alertas de emergência do Pushover ignorem o modo silencioso e o Não Perturbe, nas configurações do app e do celular.";
    AlarmReady => "Phone alarms are on. Ask me for one whenever you like, e.g. “wake me at 6:40”.\n/alarm test – ring now\n/alarm off – disconnect", "Os alarmes no celular estão ligados. Peça quando quiser, por exemplo “me acorde às 6h40”.\n/alarm test – tocar agora\n/alarm off – desconectar";
    AlarmBadKey => "Pushover didn't accept that key. Copy your User Key (not an application token) and send it again.", "O Pushover não aceitou essa chave. Copie sua User Key (não um token de aplicativo) e envie de novo.";
    AlarmOff => "Phone alarms are off. Reminders still arrive here.", "Alarmes no celular desligados. Os lembretes continuam chegando aqui.";
    AlarmTest => "Test alarm. Acknowledge it to stop.", "Alarme de teste. Confirme para parar.";
    AlarmFailed => "⚠️ I couldn't ring your phone: {error}", "⚠️ Não consegui tocar o seu celular: {error}";
    AlarmAdded => "Alarm “{title}” — {when}", "Alarme “{title}” — {when}";
    CmdHelp => "What I can do", "O que eu faço";

    // Agenda and lists
    Today => "Today", "Hoje";
    Tomorrow => "Tomorrow", "Amanhã";
    NothingScheduled => "Nothing scheduled.", "Nada marcado.";
    AllDay => "all day", "dia todo";
    Overdue => "Overdue", "Atrasadas";
    DueTasks => "Tasks", "Tarefas";
    NoTasks => "No open tasks.", "Nenhuma tarefa aberta.";
    SomedayHeader => "Without a date yet", "Ainda sem data";
    NoSomeday => "Nothing waiting for a date.", "Nada esperando uma data.";
    WaitingHeader => "Waiting for", "Aguardando";
    NoWaiting => "You're not waiting for anything.", "Você não está esperando nada.";
    NoNotes => "No notes found.", "Nenhuma nota encontrada.";
    NoLists => "No lists yet.", "Nenhuma lista ainda.";
    BirthdayOf => "🎂 {name}'s birthday", "🎂 Aniversário de {name}";

    // Changes
    EventAdded => "Added “{title}” — {when}", "Adicionei “{title}” — {when}";
    EventChanged => "Changed “{title}” — {when}", "Alterei “{title}” — {when}";
    EventRemoved => "Removed “{title}” — {when}", "Removi “{title}” — {when}";
    TaskAdded => "New task “{title}”", "Nova tarefa “{title}”";
    TaskChanged => "Changed task “{title}”", "Alterei a tarefa “{title}”";
    TaskDone => "Done: “{title}”", "Concluída: “{title}”";
    TaskRemoved => "Removed task “{title}”", "Removi a tarefa “{title}”";
    ReminderAdded => "Reminder “{title}” — {when}", "Lembrete “{title}” — {when}";
    ReminderCancelled => "Cancelled reminder “{title}”", "Cancelei o lembrete “{title}”";
    SomedayAdded => "Kept for {when}: “{title}”", "Guardado para {when}: “{title}”";
    SomedayChanged => "Updated “{title}”", "Atualizei “{title}”";
    WaitingAdded => "Waiting for “{title}”", "Aguardando “{title}”";
    WaitingResolved => "Got it: “{title}”", "Recebido: “{title}”";
    RoutineAdded => "Routine “{title}”", "Rotina “{title}”";
    RoutineStopped => "Stopped routine “{title}”", "Parei a rotina “{title}”";
    NoteSaved => "Saved note “{title}”", "Nota “{title}” salva";
    NoteRemoved => "Removed note “{title}”", "Removi a nota “{title}”";
    PersonSaved => "Remembered {title}", "Anotei sobre {title}";
    PersonRemoved => "Forgot {title}", "Esqueci {title}";
    ListChanged => "Updated list “{title}”", "Atualizei a lista “{title}”";
    PreferenceSaved => "Noted preference: {title}", "Preferência anotada: {title}";
    PreferenceRemoved => "Dropped preference: {title}", "Preferência removida: {title}";
    CalendarAdded => "New calendar “{title}”", "Nova agenda “{title}”";
    CalendarUpdated => "Updated the calendar “{title}”", "Atualizei a agenda “{title}”";
    CalendarRenamed => "Renamed the calendar “{before}” to “{title}”", "Renomeei a agenda “{before}” para “{title}”";
    CalendarDeleted => "Deleted the calendar “{title}”", "Apaguei a agenda “{title}”";
    CalendarRemoved => "Removed “{title}” from your calendars", "Tirei “{title}” das suas agendas";
    ConfirmDeleteCalendar => "Permanently delete the calendar “{title}” and all its events, past ones included ({events} in the coming year)? This can't be undone.", "Apagar para sempre a agenda “{title}” e todos os eventos dela, inclusive os passados ({events} no próximo ano)? Não dá para desfazer.";
    ConfirmRemoveCalendar => "Remove “{title}” from your Google Calendar? It stays for its owner, and only you can add it back.", "Tirar “{title}” do seu Google Agenda? Ela continua existindo para quem é dono, e só você pode adicioná-la de novo.";
    AlsoTaskList => "Its task list goes too ({tasks} open tasks).", "A lista de tarefas dela também some ({tasks} tarefas abertas).";
    TaskListKept => "Google wouldn't delete its task list; you can remove it in Google Tasks.", "O Google não deixou apagar a lista de tarefas; você pode removê-la no Google Tarefas.";
    UndoPermanent => "“{summary}” is permanent and can't be undone.", "“{summary}” é definitivo e não dá para desfazer.";
    SettingsChanged => "Settings updated", "Configurações atualizadas";

    // Confirmations and undo
    ConfirmDeleteEvent => "Delete “{title}” — {when}?", "Apagar “{title}” — {when}?";
    ConfirmGuestEvent => "“{title}” has other guests. Apply this change?\n{details}", "“{title}” tem outros convidados. Aplicar esta mudança?\n{details}";
    ConfirmDeleteGuestEvent => "“{title}” — {when} has other guests. Delete it?", "“{title}” — {when} tem outros convidados. Apagar?";
    ConfirmDeleteTask => "Delete task “{title}”?", "Apagar a tarefa “{title}”?";
    ConfirmDeleteNote => "Delete note “{title}”?", "Apagar a nota “{title}”?";
    ConfirmDeletePerson => "Forget everything about {title}?", "Esquecer tudo sobre {title}?";
    ConfirmDeletePreference => "Drop the preference “{title}”?", "Remover a preferência “{title}”?";
    ConfirmNewCalendar => "Create a new calendar “{title}”?", "Criar a agenda “{title}”?";
    Confirm => "Confirm", "Confirmar";
    Cancel => "Cancel", "Cancelar";
    Cancelled => "Cancelled.", "Cancelado.";
    Expired => "That's no longer available.", "Isso não está mais disponível.";
    UndoButton => "↩︎ Undo", "↩︎ Desfazer";
    EditButton => "✏️ Edit", "✏️ Editar";
    EditPrompt => "What should I change?", "O que devo mudar?";
    Undone => "Undone:\n{changes}", "Desfeito:\n{changes}";
    NothingToUndo => "Nothing to undo.", "Nada para desfazer.";
    UndoConflict => "I can't undo “{summary}”: it changed since.", "Não posso desfazer “{summary}”: mudou depois disso.";

    // Reminders and nudges
    ReminderEvent => "⏰ {title} — {when}", "⏰ {title} — {when}";
    ReminderTask => "📌 Task: {title}", "📌 Tarefa: {title}";
    ReminderCustom => "⏰ {title}", "⏰ {title}";
    ReminderWaiting => "⏳ Did this arrive? {title}", "⏳ Isso já chegou? {title}";
    ReminderTentative => "❔ Is “{title}” ({when}) confirmed?", "❔ “{title}” ({when}) está confirmado?";
    ReminderCheckin => "How did “{title}” go? Reply if there's anything to follow up.", "Como foi “{title}”? Responda se tiver algo para dar seguimento.";
    ButtonDone => "✅ Done", "✅ Feito";
    ButtonSnooze1h => "1 h", "1 h";
    ButtonSnooze10m => "10 min", "10 min";
    ButtonSnoozeTomorrow => "Tomorrow", "Amanhã";
    ButtonYes => "Yes", "Sim";
    ButtonNo => "No", "Não";
    ButtonNotYet => "Not yet", "Ainda não";
    ButtonNothing => "Nothing to add", "Nada a acrescentar";
    ButtonSchedule => "📅 Pick a date", "📅 Marcar data";
    ButtonLater => "Later", "Depois";
    ButtonDrop => "Drop it", "Descartar";
    SomedayOpen => "🗓 It's time to think about “{title}” ({when}).", "🗓 Hora de pensar em “{title}” ({when}).";
    SchedulePrompt => "When should “{title}” happen?", "Quando “{title}” deve acontecer?";
    MarkedDone => "Done ✔ {title}", "Feito ✔ {title}";
    Snoozed => "I'll remind you {when}.", "Lembro você {when}.";
    Noted => "Noted.", "Anotado.";

    // Sync alerts
    AlertMoved => "🔁 “{title}” moved: now {when} (was {before}).", "🔁 “{title}” mudou: agora {when} (era {before}).";
    AlertCancelled => "✖️ “{title}” ({when}) was removed from your calendar.", "✖️ “{title}” ({when}) foi removido da sua agenda.";
    AlertClash => "⚠️ “{title}” ({when}) overlaps with “{other}”.", "⚠️ “{title}” ({when}) bate com “{other}”.";

    // Chat
    Heard => "🎙 Heard: {text}", "🎙 Ouvi: {text}";
    VoiceFailed => "I couldn't understand that audio: {error}", "Não consegui entender o áudio: {error}";
    FileTooBig => "That file is over Telegram's 20 MB limit for bots.", "Esse arquivo passa do limite de 20 MB do Telegram para bots.";
    Unsupported => "I can't read that kind of message yet.", "Ainda não sei ler esse tipo de mensagem.";
    ClaudeLimit => "Claude is at its usage limit right now. Reminders and commands still work. Try again later.", "O Claude atingiu o limite de uso agora. Lembretes e comandos continuam funcionando. Tente mais tarde.";
    ClaudeAuth => "Claude rejected your token. Send /connect and paste a new one.", "O Claude recusou seu token. Envie /connect e cole um novo.";
    ClaudeError => "Something went wrong while thinking: {error}", "Algo deu errado enquanto eu pensava: {error}";
    Retry => "🔄 Retry", "🔄 Tentar de novo";
    Interrupted => "I was restarted while working on your last message.", "Fui reiniciado enquanto tratava sua última mensagem.";
    GenericError => "That didn't work: {error}", "Não deu certo: {error}";

    // Settings, status
    SettingsHeader => "<b>Settings</b>\nLanguage: {language}\nTimezone: {timezone}\nMorning briefing: {briefing}\nWeekly review: {review}\nQuiet hours: {quiet}\nSmart nudges: {nudges}\nCheck-ins: {checkins}\nChange alerts: {alerts}\nModel: {model}\n\nChange with buttons, by asking me, or e.g.\n<code>/settings timezone America/Sao_Paulo</code>\n<code>/settings briefing 07:30</code>\n<code>/settings review 18:00</code>\n<code>/settings quiet 22:00-08:00</code>", "<b>Configurações</b>\nIdioma: {language}\nFuso horário: {timezone}\nResumo da manhã: {briefing}\nRevisão semanal: {review}\nHorário de silêncio: {quiet}\nSugestões: {nudges}\nPerguntas depois de eventos: {checkins}\nAvisos de mudanças: {alerts}\nModelo: {model}\n\nMude pelos botões, me pedindo, ou por exemplo\n<code>/settings timezone America/Sao_Paulo</code>\n<code>/settings briefing 07:30</code>\n<code>/settings review 18:00</code>\n<code>/settings quiet 22:00-08:00</code>";
    On => "on", "ligado";
    Off => "off", "desligado";
    SettingLanguage => "Language", "Idioma";
    SettingBriefing => "Briefing", "Resumo";
    SettingReview => "Review", "Revisão";
    SettingNudges => "Nudges", "Sugestões";
    SettingCheckins => "Check-ins", "Pós-evento";
    SettingAlerts => "Alerts", "Avisos";
    SettingModel => "Model", "Modelo";
    SettingCalendars => "Calendars", "Agendas";
    BadSetting => "I didn't understand that setting.", "Não entendi essa configuração.";
    Muted => "Nudges paused until {when}.", "Avisos pausados até {when}.";
    Unmuted => "Nudges are on again.", "Avisos religados.";
    MuteUsage => "Use /mute 2h, /mute 1d or /mute off.", "Use /mute 2h, /mute 1d ou /mute off.";
    Status => "Google: {google}\nClaude: {claude}\nTimezone: {timezone}", "Google: {google}\nClaude: {claude}\nFuso horário: {timezone}";
    Connected => "connected", "conectado";
    NotConnected => "not connected", "não conectado";
    ReconnectWhich => "What do you want to reconnect?", "O que você quer reconectar?";
    ExportCaption => "Your notes, people, lists, preferences and undated items.", "Suas notas, pessoas, listas, preferências e itens sem data.";
    BriefingTitle => "☀️ Good morning!", "☀️ Bom dia!";
    ReviewTitle => "🗂 Weekly review", "🗂 Revisão da semana";
}

pub fn t(lang: Lang, msg: Msg) -> String {
    msg.get(lang).to_string()
}

/// Fills `{name}` placeholders. Values are inserted verbatim and never re-expanded.
pub fn tf(lang: Lang, msg: Msg, args: &[(&str, &str)]) -> String {
    let mut rest = msg.get(lang);
    let mut out = String::with_capacity(rest.len());
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let tail = &rest[open + 1..];
        match tail.find('}').and_then(|close| {
            let name = &tail[..close];
            args.iter().find(|(k, _)| *k == name).map(|(_, v)| (close, *v))
        }) {
            Some((close, value)) => {
                out.push_str(value);
                rest = &tail[close + 1..];
            }
            None => {
                out.push('{');
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

pub fn weekday(lang: Lang, day: Weekday) -> &'static str {
    let i = day.to_monday_zero_offset() as usize;
    match lang {
        Lang::En => ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"][i],
        Lang::Pt => ["seg", "ter", "qua", "qui", "sex", "sáb", "dom"][i],
    }
}

/// "Fri 4 Dec" / "sex 4/12", with the year only when it differs from today's.
pub fn date(lang: Lang, d: Date, today: Date) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let base = match lang {
        Lang::En => format!(
            "{} {} {}",
            weekday(lang, d.weekday()),
            d.day(),
            MONTHS[d.month() as usize - 1]
        ),
        Lang::Pt => format!("{} {}/{}", weekday(lang, d.weekday()), d.day(), d.month()),
    };
    match (d.year() == today.year(), lang) {
        (true, _) => base,
        (false, Lang::En) => format!("{base} {}", d.year()),
        (false, Lang::Pt) => format!("{base}/{}", d.year()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn placeholders(s: &str) -> BTreeSet<String> {
        s.split('{')
            .skip(1)
            .filter_map(|p| p.split_once('}'))
            .map(|(n, _)| n.to_string())
            .collect()
    }

    #[test]
    fn translations_use_the_same_placeholders() {
        for &m in Msg::ALL {
            assert_eq!(placeholders(m.get(Lang::En)), placeholders(m.get(Lang::Pt)), "{m:?}");
        }
    }

    #[test]
    fn values_are_not_expanded_again() {
        let s = tf(Lang::En, Msg::EventAdded, &[("title", "{when}"), ("when", "now")]);
        assert_eq!(s, "Added “{when}” — now");
    }
}
