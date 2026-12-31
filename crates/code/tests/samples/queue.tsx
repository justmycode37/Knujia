import React from 'react';
type Props = { name: string; size?: number };
/** Shows a queue. */
export const Queue: React.FC<Props> = ({ name }) => {
  const [open, setOpen] = useState(false);
  return <div className="queue" onClick={() => setOpen(!open)}>{name}</div>;
};
export default function Page() { return <Queue name="a" />; }
