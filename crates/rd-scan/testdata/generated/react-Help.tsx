import { useState } from 'react';

export default function Help() {
  const [topic, setTopic] = useState('coupons');

  function next() {
    if (topic === 'coupons') {
      setTopic('shipping');
    } else {
      setTopic('coupons');
    }
  }

  return (
    <section id="help-panel">
      <h2 id="help-title">Help: {topic}</h2>
      <p>SAVE10 takes 10% off. OLD5 has expired.</p>
      <button id="help-next" onClick={next}>
        Next topic
      </button>
    </section>
  );
}
