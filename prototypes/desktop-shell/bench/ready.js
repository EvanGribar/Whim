// Runs in the page in both shells: waits until React has rendered and two
// frames have gone out, then reports how many elements #root holds.
new Promise((resolve) => {
  const check = () => {
    const count = document.querySelectorAll("#root *").length;
    if (count > 20) requestAnimationFrame(() => requestAnimationFrame(() => resolve(count)));
    else setTimeout(check, 10);
  };
  check();
})
