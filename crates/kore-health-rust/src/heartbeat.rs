//! El latido demuestra que la agenda y los workers siguen vivos: la agenda apunta la hora en la
//! caché y encola un trabajo que hace lo mismo al ejecutarse.

use async_trait::async_trait;
use laravel::prelude::*;
use laravel::queue::{Queueable, job};
use laravel::time::Timestamp;
use laravel::{cache, lang};

use crate::check::{Check, Outcome};

const MAX_AGE_MINUTES: i64 = 5;

#[derive(Clone, Copy)]
pub enum Heartbeat {
    Schedule,
    Queue,
}

impl Heartbeat {
    const fn key(self) -> &'static str {
        match self {
            Self::Schedule => "health:heartbeat:schedule",
            Self::Queue => "health:heartbeat:queue",
        }
    }

    pub async fn beat(self) -> laravel::Result<()> {
        cache::put(self.key(), laravel::now().timestamp(), 7.days()).await
    }

    async fn last(self) -> laravel::Result<Option<Timestamp>> {
        cache::get(self.key()).await
    }
}

#[async_trait]
impl Check for Heartbeat {
    fn name(&self) -> &str {
        match self {
            Self::Schedule => "Schedule",
            Self::Queue => "Queue",
        }
    }

    fn label(&self) -> String {
        match self {
            Self::Schedule => lang::get!("Agenda"),
            Self::Queue => lang::get!("Cola"),
        }
    }

    async fn run(&self) -> laravel::Result<Outcome> {
        let stopped = |message| Outcome::failed(lang::get!("Parada"), message);

        let Some(last) = self.last().await? else {
            return Ok(stopped(match self {
                Self::Schedule => lang::get!("La agenda no ha corrido todavía: arranca schedule:work."),
                Self::Queue => lang::get!("Ningún worker ha atendido la cola todavía: arranca queue:work."),
            }));
        };

        let minutes = (laravel::now().timestamp().as_second() - last.as_second()) / 60;

        if minutes <= MAX_AGE_MINUTES {
            return Ok(Outcome::ok("Ok"));
        }

        Ok(stopped(match self {
            Self::Schedule => lang::get!("La agenda no corre desde hace :minutes minutos.", minutes = minutes),
            Self::Queue => lang::get!(
                "Ningún worker atiende la cola desde hace :minutes minutos.",
                minutes = minutes
            ),
        }))
    }
}

#[derive(Queueable)]
pub struct QueueHeartbeat {}

#[job]
impl QueueHeartbeat {
    async fn handle(self) -> laravel::Result<()> {
        Heartbeat::Queue.beat().await
    }
}
