//! 窗口占有后台服务期间唯一写会话状态的线程；按收到的顺序写，界面线程不等数据库
use crate::{session::search, session::task::Task, storage::store::Store};
use std::{
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};

enum Job {
    Save(Task),
    Index(Task),
    Flush(mpsc::Sender<()>),
    External(Vec<Task>, i64, mpsc::Sender<bool>),
}

#[derive(Clone)]
pub struct Persister {
    jobs: mpsc::Sender<Job>,
}

impl Persister {
    /// `on_error` 在写库线程上调用，收到的是给人看的错误说明
    pub fn spawn(store: Arc<Store>, on_error: impl Fn(String) + Send + 'static) -> Self {
        let (jobs, queue) = mpsc::channel();
        thread::spawn(move || {
            for job in queue {
                let result = match job {
                    Job::Save(task) => store.save(&task),
                    Job::Index(task) => {
                        // 本机 CLI 的会话记录缺失不能影响保存；搜索页刷新时会报告索引失败
                        let _ = search::index_task(&store, &task);
                        Ok(())
                    }
                    Job::Flush(done) => {
                        let _ = done.send(());
                        Ok(())
                    }
                    Job::External(tasks, through, done) => {
                        let result = store.save_external(&tasks, through);
                        let _ = done.send(result.is_ok());
                        result
                    }
                };
                if let Err(error) = result {
                    on_error(format!("保存任务失败：{error}"));
                }
            }
        });
        Self { jobs }
    }

    pub fn save(&self, task: &Task) {
        let _ = self.jobs.send(Job::Save(task.clone()));
    }

    pub fn index(&self, task: &Task) {
        let _ = self.jobs.send(Job::Index(task.clone()));
    }

    /// 返回的 channel 在之前排队的写入都完成后收到消息
    pub fn flush(&self) -> mpsc::Receiver<()> {
        let (done, wait) = mpsc::channel();
        let _ = self.jobs.send(Job::Flush(done));
        wait
    }

    pub fn flush_within(&self, limit: Duration) {
        let _ = self.flush().recv_timeout(limit);
    }

    /// 外部会话的状态和队列游标在同一个事务里写；返回的 channel 收到是否写成功
    pub fn external(&self, tasks: Vec<Task>, through: i64) -> mpsc::Receiver<bool> {
        let (done, wait) = mpsc::channel();
        let _ = self.jobs.send(Job::External(tasks, through, done));
        wait
    }
}
