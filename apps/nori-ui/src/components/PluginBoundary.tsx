import { Component, type ReactNode } from 'react';
import { CircleAlert } from 'lucide-react';

interface Props {
  /** Who is being protected: the plugin id, or the part of the core a plugin replaced. */
  label: string;
  /** What to show instead when nothing else can be drawn. */
  fallback?: ReactNode;
  /** Called once with the error, so the plugins page can say which plugin is broken. */
  onError?: (label: string, error: Error) => void;
  children: ReactNode;
}

interface State {
  error: Error | null;
}

/**
 * Keeps one failing component from taking the window down with it. A plugin's route, slot, shell or
 * work group may throw while rendering; what is shown then is the error and what the core would
 * have drawn, and the next change of `label` starts over.
 */
export class PluginBoundary extends Component<Props, State> {
  state: State = { error: null };

  static getDerivedStateFromError(error: Error): State {
    return { error };
  }

  componentDidCatch(error: Error): void {
    this.props.onError?.(this.props.label, error);
  }

  componentDidUpdate(previous: Props): void {
    if (previous.label !== this.props.label && this.state.error) this.setState({ error: null });
  }

  render(): ReactNode {
    const { error } = this.state;
    if (!error) return this.props.children;
    if (this.props.fallback !== undefined) return this.props.fallback;
    return <div className="banner error plugin-error" role="alert">
      <CircleAlert size={14}/>
      <span>{this.props.label} 出错了：{error.message}</span>
      <button className="btn" type="button" onClick={() => this.setState({ error: null })}>重试</button>
    </div>;
  }
}
