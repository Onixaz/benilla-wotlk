//! The GM ticket sends. The client's own gates (an open ticket for an edit or delete, a GM answer
//! for a resolve) run before these, in the app; the server's answers are the only truth.

use anyhow::Result;

use crate::messages::{self, opcode};

use super::WorldWriter;

impl WorldWriter {
    /// File a ticket (`CMSG_GMTICKET_CREATE`, sender `0x5ac8f0`), from `map` and `pos` where the
    /// player stands; `more_help` is the follow-up to a GM's answer. Answered by
    /// `SMSG_GMTICKET_CREATE`.
    pub fn gm_ticket_create(
        &mut self,
        map: u32,
        pos: [f32; 3],
        text: &str,
        need_response: bool,
        more_help: bool,
    ) -> Result<()> {
        self.send(
            opcode::CMSG_GMTICKET_CREATE,
            &messages::gm_ticket_create(map, pos, text, need_response, more_help),
        )
    }

    /// Edit the open ticket's text (sender `0x5acb50`).
    pub fn gm_ticket_updatetext(&mut self, text: &str) -> Result<()> {
        self.send(
            opcode::CMSG_GMTICKET_UPDATETEXT,
            &messages::gm_ticket_updatetext(text),
        )
    }

    /// Ask for the open ticket (`0x5acbf0`): on world entry, every 10 minutes with the toast up,
    /// and after a landed write.
    pub fn gm_ticket_get(&mut self) -> Result<()> {
        self.send(opcode::CMSG_GMTICKET_GETTICKET, &[])
    }

    /// Abandon the open ticket (`0x5acc60`); the reply carries 9.
    pub fn gm_ticket_delete(&mut self) -> Result<()> {
        self.send(opcode::CMSG_GMTICKET_DELETETICKET, &[])
    }

    /// Ask whether the ticket queue is open, as `GetGMStatus` (`0x5ad1c0`) does.
    pub fn gm_ticket_system_status(&mut self) -> Result<()> {
        self.send(opcode::CMSG_GMTICKET_SYSTEMSTATUS, &[])
    }

    /// Accept a GM's answer as resolving the ticket (`0x5acce0`).
    pub fn gm_response_resolve(&mut self) -> Result<()> {
        self.send(opcode::CMSG_GMRESPONSE_RESOLVE, &[])
    }

    /// Report lag of `kind` from where the player stands (`CMSG_GM_REPORT_LAG`, `0x5acf30`).
    pub fn gm_report_lag(&mut self, kind: u32, map: u32, pos: [f32; 3]) -> Result<()> {
        self.send(
            opcode::CMSG_GM_REPORT_LAG,
            &messages::gm_report_lag(kind, map, pos),
        )
    }

    /// Send the survey's answers (`CMSG_GMSURVEY_SUBMIT`, `0x5acd50`).
    pub fn gm_survey_submit(
        &mut self,
        survey: u32,
        answers: &[(u32, u8, String)],
        comment: &str,
    ) -> Result<()> {
        self.send(
            opcode::CMSG_GMSURVEY_SUBMIT,
            &messages::gm_survey_submit(survey, answers, comment),
        )
    }

    /// `CMSG_BUG` (`0x6b22a0`): `suggestion` (`0` bug, `1` suggestion), environment `content`
    /// with length-including-NUL, and the user's `description` with length-including-NUL.
    pub fn report_bug(&mut self, suggestion: u32, content: &str, description: &str) -> Result<()> {
        let content_bytes = content.as_bytes();
        let desc_bytes = description.as_bytes();
        let mut body = Vec::with_capacity(12 + content_bytes.len() + 1 + desc_bytes.len() + 1);
        body.extend_from_slice(&suggestion.to_le_bytes());
        body.extend_from_slice(&((content_bytes.len() + 1) as u32).to_le_bytes());
        body.extend_from_slice(content_bytes);
        body.push(0);
        body.extend_from_slice(&((desc_bytes.len() + 1) as u32).to_le_bytes());
        body.extend_from_slice(desc_bytes);
        body.push(0);
        self.send(opcode::CMSG_BUG, &body)
    }
}
